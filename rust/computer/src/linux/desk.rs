//! Windows and displays: EWMH for what a window manager is asked, RandR for the
//! displays, the X window tree for what is in front.

use super::Linux;
use crate::{Rect, Screen, Shape};
use anyhow::{anyhow, bail, Result};
use std::time::Duration;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, MapState,
};

/// How long a window manager or an application is given to do what was asked.
const ANSWER: Duration = Duration::from_millis(1500);
const ADD: u32 = 1;
const REMOVE: u32 = 0;
const ICONIC: u32 = 3;

impl Linux {
    fn exists(&mut self, window: u64) -> Result<u32> {
        use crate::Native as _;
        self.windows()?
            .iter()
            .any(|w| w.id == window)
            .then(|| u32::try_from(window).ok())
            .flatten()
            .ok_or_else(|| anyhow!("that window is gone"))
    }

    /// A request to the window manager about one window.
    fn ask(&self, window: u32, message: u32, data: [u32; 5]) -> Result<()> {
        let ask = ClientMessageEvent::new(32, window, message, data);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.x.send_event(false, self.root, mask, ask)?.check()?;
        Ok(())
    }

    pub(super) fn states(&self, window: u32) -> Vec<u32> {
        self.words(window, self.atoms.state)
    }

    fn shown(&self, window: u32) -> bool {
        let at = self.x.get_window_attributes(window).ok().and_then(|c| c.reply().ok());
        at.is_some_and(|a| a.map_state == MapState::VIEWABLE)
    }

    pub(super) fn shape(&mut self, window: u64, shape: Shape) -> Result<()> {
        let window = self.exists(window)?;
        if !self.managed() {
            bail!("no window manager runs on this display, so a window cannot be minimized, maximized or restored");
        }
        let [across, down, full, hidden] = [self.atoms.maxh, self.atoms.maxv, self.atoms.full, self.atoms.hidden];
        let state = self.atoms.state;
        let set = |me: &Self, how: u32, a: u32, b: u32| me.ask(window, state, [how, a, b, 2, 0]);
        if shape == Shape::Minimized {
            self.ask(window, self.atoms.change, [ICONIC, 0, 0, 0, 0])?;
        } else {
            // A minimized window is brought back first.
            // Waited for, so what follows is asked of a window that is back.
            if self.states(window).contains(&hidden) {
                self.ask(window, self.atoms.active, [2, 0, 0, 0, 0])?;
                self.ears.watch.until(ANSWER, || !self.states(window).contains(&hidden) && self.shown(window));
            }
            if shape != Shape::Full {
                set(self, REMOVE, full, 0)?;
            }
            match shape {
                Shape::Maximized => set(self, ADD, across, down)?,
                Shape::Full => set(self, ADD, full, 0)?,
                Shape::Normal => set(self, REMOVE, across, down)?,
                Shape::Minimized => {}
            }
        }
        let reached = || {
            if shape != Shape::Minimized && !self.shown(window) {
                return false;
            }
            let now = self.states(window);
            let has = |a| now.contains(&a);
            match shape {
                Shape::Minimized => has(hidden),
                Shape::Maximized => has(across) && has(down) && !has(full) && !has(hidden),
                Shape::Full => has(full) && !has(hidden),
                Shape::Normal => !has(across) && !has(down) && !has(full) && !has(hidden),
            }
        };
        self.ears
            .watch
            .until(ANSWER, reached)
            .then_some(())
            .ok_or_else(|| anyhow!("the window manager did not make the window {shape:?}"))
    }

    pub(super) fn place(&mut self, window: u64, rect: Rect) -> Result<()> {
        let window = self.exists(window)?;
        if rect.w <= 0 || rect.h <= 0 {
            bail!("a window needs a width and a height");
        }
        let before = self.describe(window, 0).ok_or_else(|| anyhow!("that window is gone"))?.rect;
        if self.managed() {
            let [across, down, full] = [self.atoms.maxh, self.atoms.maxv, self.atoms.full];
            let held = self.states(window);
            if held.contains(&full) {
                self.ask(window, self.atoms.state, [REMOVE, full, 0, 2, 0])?;
            }
            if held.contains(&across) || held.contains(&down) {
                self.ask(window, self.atoms.state, [REMOVE, across, down, 2, 0])?;
            }
            // Static gravity: the numbers are for the window itself, not its
            // frame. All four are given, by a person's tool.
            let flags = 10 | (0xf << 8) | (2 << 12);
            let data = [flags, rect.x as u32, rect.y as u32, rect.w as u32, rect.h as u32];
            self.ask(window, self.atoms.moveresize, data)?;
        } else {
            let to = ConfigureWindowAux::new().x(rect.x).y(rect.y).width(rect.w as u32).height(rect.h as u32);
            self.x.configure_window(window, &to)?.check()?;
        }
        let at = |me: &Self| me.describe(window, 0).map(|w| w.rect);
        if self.ears.watch.clone().until(ANSWER, || at(self) == Some(rect)) {
            return Ok(());
        }
        match at(self) {
            // A terminal keeps its size to whole characters.
            Some(now) if now != before && (now.x, now.y) == (rect.x, rect.y) => Ok(()),
            now => bail!("the window did not go there: it is at {now:?}"),
        }
    }

    /// Asks, as the close button does. A window that cannot be asked is left
    /// alone: it is never killed.
    pub(super) fn close(&mut self, window: u64) -> Result<()> {
        let window = self.exists(window)?;
        if !self.words(window, self.atoms.protocols).contains(&self.atoms.delete) {
            bail!("that window takes no close request, and it is never killed");
        }
        if self.managed() {
            return self.ask(window, self.atoms.close, [x11rb::CURRENT_TIME, 2, 0, 0, 0]);
        }
        let data = [self.atoms.delete, x11rb::CURRENT_TIME, 0, 0, 0];
        let bye = ClientMessageEvent::new(32, window, self.atoms.protocols, data);
        self.x.send_event(false, window, EventMask::NO_EVENT, bye)?.check()?;
        Ok(())
    }

    pub(super) fn displays(&mut self) -> Result<Vec<Screen>> {
        let mut monitors = self.x.randr_get_monitors(self.root, true)?.reply()?.monitors;
        monitors.sort_by_key(|m| (!m.primary, m.x, m.y));
        let mut out = Vec::new();
        for m in monitors {
            let name = self.x.get_atom_name(m.name)?.reply()?.name;
            out.push(Screen {
                name: String::from_utf8_lossy(&name).into_owned(),
                rect: Rect { x: m.x.into(), y: m.y.into(), w: m.width.into(), h: m.height.into() },
                // X counts in physical pixels.
                scale: 100,
            });
        }
        Ok(out)
    }

    /// Whether a click at a point of the root lands in this child of it.
    fn takes(&self, child: u32, x: i32, y: i32) -> bool {
        let Some(at) = self.x.get_window_attributes(child).ok().and_then(|c| c.reply().ok()) else { return false };
        if at.map_state != MapState::VIEWABLE {
            return false;
        }
        let Some(g) = self.x.get_geometry(child).ok().and_then(|c| c.reply().ok()) else { return false };
        let edge = i32::from(g.border_width);
        let (left, top) = (i32::from(g.x), i32::from(g.y));
        let outer = Rect { x: left, y: top, w: i32::from(g.width) + 2 * edge, h: i32::from(g.height) + 2 * edge };
        if !outer.holds(x, y) {
            return false;
        }
        // A window may be shaped to let clicks through parts of it.
        let (inx, iny) = (x - left - edge, y - top - edge);
        [shape::SK::BOUNDING, shape::SK::INPUT].into_iter().all(|kind| {
            let Some(r) = self.x.shape_get_rectangles(child, kind).ok().and_then(|c| c.reply().ok()) else {
                return true;
            };
            r.rectangles.iter().any(|r| {
                let area = Rect { x: r.x.into(), y: r.y.into(), w: r.width.into(), h: r.height.into() };
                area.holds(inx, iny)
            })
        })
    }

    /// The listed window a frame holds.
    fn inside(&self, frame: u32, listed: &[u32], depth: u8) -> Option<u32> {
        if listed.contains(&frame) {
            return Some(frame);
        }
        if depth == 0 {
            return None;
        }
        let children = self.x.query_tree(frame).ok()?.reply().ok()?.children;
        children.into_iter().rev().find_map(|c| self.inside(c, listed, depth - 1))
    }

    /// The window a click would reach, menus and other windows the window
    /// manager does not list included.
    pub(super) fn front(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        let listed = self.words(self.root, self.atoms.stacking);
        let children = self.x.query_tree(self.root)?.reply()?.children;
        let Some(top) = children.into_iter().rev().find(|c| self.takes(*c, x, y)) else { return Ok(None) };
        let own = self.inside(top, &listed, 3).unwrap_or(top);
        // Without a manager's list, a root child is a window itself.
        Ok(Some(u64::from(own)))
    }

    /// Text of a property, for where a window says its menus are.
    pub(super) fn property(&self, window: u32, name: &str) -> Option<String> {
        let atom = self.x.intern_atom(true, name.as_bytes()).ok()?.reply().ok()?.atom;
        if atom == u32::from(AtomEnum::NONE) {
            return None;
        }
        let kind: u32 = xproto::AtomEnum::ANY.into();
        let r = self.x.get_property(false, window, atom, kind, 0, 1024).ok()?.reply().ok()?;
        (!r.value.is_empty()).then(|| String::from_utf8_lossy(&r.value).trim_end_matches('\0').to_owned())
    }
}
