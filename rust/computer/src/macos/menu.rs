//! The commands of an application's menus, open or not. Accessibility knows the
//! items of a closed menu, and performing one's press runs it with nothing
//! opening on the screen.

use super::ax::{self, Ax};
use super::walk::Found;
use super::{common, rules};
use crate::{Element, Rect, Role};
use anyhow::{anyhow, bail, Result};
use objc2_core_foundation::{CFArray, CFString};
use std::time::{Duration, Instant};

/// A part of the menus is worse than none: a name could look unique that is not.
const BUDGET: Duration = Duration::from_secs(3);
const DEPTH: usize = 5;

struct Reading {
    pid: u32,
    window: u64,
    deadline: Instant,
    found: Vec<Found>,
}

impl Reading {
    fn menu(&mut self, menu: &Ax, names: &CFArray, within: &[String]) -> Result<()> {
        for item in menu.elements("AXChildren").unwrap_or_default() {
            if Instant::now() >= self.deadline {
                bail!("the menus did not answer in time");
            }
            // One message for each item: a menu bar holds hundreds.
            let Ok(values) = item.many(names) else {
                continue;
            };
            let at = |i: usize| values.get(i).and_then(Option::as_ref);
            let string = |i: usize| at(i).and_then(|v| ax::text(v)).filter(|s| !s.is_empty());
            // Separators have no title.
            let Some(name) = string(0) else {
                continue;
            };
            let submenus = at(1).map(ax::elements).unwrap_or_default();
            if let Some(submenu) = submenus.first() {
                if within.len() < DEPTH {
                    let mut within = within.to_vec();
                    within.push(name);
                    self.menu(submenu, names, &within)?;
                }
                continue;
            }
            let on = string(2).and_then(|m| rules::marked(&m));
            self.found.push(Found {
                element: Element {
                    id: common::id(self.pid, item.identity()),
                    role: Role::Item,
                    name,
                    value: None,
                    // A closed menu has no place on the screen.
                    rect: Rect::default(),
                    window: self.window,
                    pid: self.pid,
                    enabled: string(3).is_none_or(|v| v == "true"),
                    focused: false,
                    showing: false,
                    secret: false,
                    on,
                    within: within.to_vec(),
                },
                ax: item,
            });
        }
        Ok(())
    }
}

/// Every command in the menu bar of the application that owns `window`. The
/// first menu is the system's own and is left out.
pub fn commands(pid: u32, window: u64) -> Result<Vec<Found>> {
    let bar = Ax::app(pid)
        .element("AXMenuBar")
        .ok_or_else(|| anyhow!("the application has no menu bar"))?;
    let titles = bar
        .elements("AXChildren")
        .map_err(|e| anyhow!("could not read the menu bar: {}", ax::describe(e)))?;
    let mut reading = Reading {
        pid,
        window,
        deadline: Instant::now() + BUDGET,
        found: Vec::new(),
    };
    let names =
        ["AXTitle", "AXChildren", "AXMenuItemMarkChar", "AXEnabled"].map(CFString::from_static_str);
    let names = CFArray::from_objects(&names.each_ref().map(|n| &**n));
    for title in titles.iter().skip(1) {
        let Some(name) = title.string("AXTitle") else {
            continue;
        };
        if let Some(menu) = title.elements("AXChildren").unwrap_or_default().first() {
            reading.menu(menu, names.as_opaque(), &[name])?;
        }
    }
    Ok(reading.found)
}
