//! The desktop as last read. The front window and the window list are read
//! again only after the platform reports a change, or after an act of ours.
//! Hanzo's own windows are no part of it: a request typed in the quick prompt
//! is about the window behind it.

use crate::{Act, Element, Native, Rect, Tree, Window};
use anyhow::Result;
use hanzo_computer::{Screen, Shot, Word};
use std::time::Duration;

/// What `over` answers for one of Hanzo's own windows.
pub(super) const OURS: u64 = 0;

/// The window in front: the one with the keyboard, or the topmost while Hanzo's
/// own prompt has it.
pub(super) fn front(windows: &[Window]) -> Option<&Window> {
    windows.iter().find(|w| w.focused).or(windows.first())
}

pub(super) struct View {
    inner: Box<dyn Native>,
    windows: Option<Vec<Window>>,
    front: Option<Tree>,
    /// Hanzo's own windows, by id.
    own: Vec<u64>,
}

impl View {
    pub(super) fn new(inner: Box<dyn Native>) -> View {
        View {
            inner,
            windows: None,
            front: None,
            own: Vec::new(),
        }
    }

    fn forget(&mut self) {
        self.windows = None;
        self.front = None;
    }

    fn first(&mut self) -> Result<Option<u64>> {
        Ok(front(&self.windows()?).map(|w| w.id))
    }

    /// Drops what has changed since it was read. A platform that cannot say
    /// is read every time.
    fn current(&mut self) {
        if self.inner.wait(Duration::ZERO).unwrap_or(true) {
            self.forget();
        }
    }
}

impl Native for View {
    fn windows(&mut self) -> Result<Vec<Window>> {
        self.current();
        if let Some(windows) = &self.windows {
            return Ok(windows.clone());
        }
        let (own, windows): (Vec<Window>, Vec<Window>) = self
            .inner
            .windows()?
            .into_iter()
            .partition(|w| w.pid == std::process::id());
        self.own = own.iter().map(|w| w.id).collect();
        self.windows = Some(windows.clone());
        Ok(windows)
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        if window.is_some() {
            return self.inner.look(window);
        }
        self.current();
        if let Some(tree) = &self.front {
            return Ok(tree.clone());
        }
        let id = self.first()?;
        let tree = self.inner.look(id)?;
        self.front = Some(tree.clone());
        Ok(tree)
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        self.inner.terminals()
    }

    fn text(&mut self, element: u64, tail: usize) -> Result<String> {
        self.inner.text(element, tail)
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        self.forget();
        self.inner.act(act)
    }

    fn menu(&mut self, window: Option<u64>) -> Result<Vec<Element>> {
        let id = window.or(self.first()?);
        self.inner.menu(id)
    }

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        self.inner.shot(rect)
    }

    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>> {
        self.inner.read(rect)
    }

    fn screen(&mut self) -> Result<(i32, i32)> {
        self.inner.screen()
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        self.inner.screens()
    }

    fn over(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        let top = self.inner.over(x, y)?;
        Ok(top.map(|id| if self.own.contains(&id) { OURS } else { id }))
    }

    fn pointer(&mut self) -> Result<(i32, i32)> {
        self.inner.pointer()
    }

    fn idle(&mut self) -> Result<Duration> {
        self.inner.idle()
    }

    fn wait(&mut self, within: Duration) -> Result<bool> {
        let changed = self.inner.wait(within)?;
        if changed {
            self.forget();
        }
        Ok(changed)
    }
}
