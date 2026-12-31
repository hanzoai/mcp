//! The desktop without Hanzo's own windows: a request typed in the quick prompt
//! is about the window behind it. Controls read are kept by the platform alone,
//! which knows how long each application's word holds; words read in pixels
//! are kept here for as long as the pixels are the same.

use crate::{Act, Element, Native, Rect, Tree, Window};
use anyhow::Result;
use hanzo_computer::{Screen, Shot, Status, Word};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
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
    /// Hanzo's own windows, by id.
    own: Vec<u64>,
    /// The controls last read, the focused window id, and the picture hash.
    tree: Option<(Option<u64>, u64, Tree)>,
    /// The words last read, and the picture they were read in.
    words: Option<(u64, Vec<Word>)>,
}

impl View {
    pub(super) fn new(inner: Box<dyn Native>) -> View {
        View {
            inner,
            own: Vec::new(),
            tree: None,
            words: None,
        }
    }

    fn first(&mut self) -> Result<Option<u64>> {
        Ok(front(&self.windows()?).map(|w| w.id))
    }

    fn snapshot(&mut self, rect: Option<Rect>) -> Option<u64> {
        self.inner.shot(rect).ok().map(|shot| {
            let mut hasher = DefaultHasher::new();
            let area = rect.map(|r| (r.x, r.y, r.w, r.h));
            (area, shot.w, shot.h, &shot.rgba).hash(&mut hasher);
            hasher.finish()
        })
    }
}

impl Native for View {
    fn windows(&mut self) -> Result<Vec<Window>> {
        let (own, windows): (Vec<Window>, Vec<Window>) = self
            .inner
            .windows()?
            .into_iter()
            .partition(|w| w.pid == std::process::id());
        self.own = own.iter().map(|w| w.id).collect();
        Ok(windows)
    }

    fn look(&mut self, window: Option<u64>) -> Result<Tree> {
        let id = match window {
            Some(id) => Some(id),
            None => self.first()?,
        };
        if window.is_none() {
            if let Some((cached_id, cached_print)) =
                self.tree.as_ref().map(|(cid, print, _)| (*cid, *print))
            {
                if cached_id == id && self.snapshot(None) == Some(cached_print) {
                    if let Some((_, _, cached_tree)) = &self.tree {
                        return Ok(cached_tree.clone());
                    }
                }
            }
        }
        let tree = self.inner.look(id)?;
        if window.is_none() {
            let print = self.snapshot(None);
            self.tree = print.map(|print| (id, print, tree.clone()));
        }
        Ok(tree)
    }

    fn terminals(&mut self) -> Result<Vec<Element>> {
        self.inner.terminals()
    }

    fn text(&mut self, element: u64, tail: usize) -> Result<String> {
        self.inner.text(element, tail)
    }

    fn act(&mut self, act: &Act) -> Result<()> {
        self.tree = None;
        self.words = None;
        self.inner.act(act)
    }

    fn menu(&mut self, window: Option<u64>) -> Result<Vec<Element>> {
        let id = window.or(self.first()?);
        self.inner.menu(id)
    }

    fn status(&mut self, window: u64) -> Result<Status> {
        self.inner.status(window)
    }

    fn help(&mut self, element: u64) -> Result<String> {
        self.inner.help(element)
    }

    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        self.inner.shot(rect)
    }

    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>> {
        // With no picture to tell by, they are read.
        let print = self.snapshot(rect);
        if let Some((had, words)) = &self.words {
            if Some(*had) == print {
                return Ok(words.clone());
            }
        }
        let words = self.inner.read(rect)?;
        self.words = print.map(|print| (print, words.clone()));
        Ok(words)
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
            self.tree = None;
            self.words = None;
        }
        Ok(changed)
    }
}
