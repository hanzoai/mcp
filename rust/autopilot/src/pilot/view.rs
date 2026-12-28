//! The desktop as last read. The front window and the window list are read
//! again only after the platform reports a change, or after an act of ours.

use crate::{Act, Element, Native, Rect, Tree, Window};
use anyhow::Result;
use hanzo_computer::{Screen, Shot, Word};
use std::time::Duration;

pub(super) struct View {
    inner: Box<dyn Native>,
    windows: Option<Vec<Window>>,
    front: Option<Tree>,
}

impl View {
    pub(super) fn new(inner: Box<dyn Native>) -> View {
        View {
            inner,
            windows: None,
            front: None,
        }
    }

    fn forget(&mut self) {
        self.windows = None;
        self.front = None;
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
        let windows = self.inner.windows()?;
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
        let tree = self.inner.look(None)?;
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
        self.inner.menu(window)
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
        self.inner.over(x, y)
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
