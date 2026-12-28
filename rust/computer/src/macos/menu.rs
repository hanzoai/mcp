//! The commands of an application's menus, open or not. Accessibility knows the
//! items of a closed menu, and performing one's press runs it with nothing
//! opening on the screen.

use super::ax::{self, Ax};
use super::walk::Found;
use super::{common, rules};
use crate::{Element, Rect, Role};
use anyhow::{anyhow, bail, Result};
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
    fn menu(&mut self, menu: &Ax, within: &[String]) -> Result<()> {
        for item in menu.elements("AXChildren").unwrap_or_default() {
            if Instant::now() >= self.deadline {
                bail!("the menus did not answer in time");
            }
            // Separators have no title.
            let Some(name) = item.string("AXTitle").filter(|t| !t.is_empty()) else {
                continue;
            };
            let submenus = item.elements("AXChildren").unwrap_or_default();
            if let Some(submenu) = submenus.first() {
                if within.len() < DEPTH {
                    let mut within = within.to_vec();
                    within.push(name);
                    self.menu(submenu, &within)?;
                }
                continue;
            }
            let on = item
                .string("AXMenuItemMarkChar")
                .and_then(|m| rules::marked(&m));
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
                    enabled: item.boolean("AXEnabled").unwrap_or(true),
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
    for title in titles.iter().skip(1) {
        let Some(name) = title.string("AXTitle") else {
            continue;
        };
        if let Some(menu) = title.elements("AXChildren").unwrap_or_default().first() {
            reading.menu(menu, &[name])?;
        }
    }
    Ok(reading.found)
}
