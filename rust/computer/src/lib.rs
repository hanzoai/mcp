//! Native desktop control. One trait, one implementation per platform:
//! Linux (AT-SPI over D-Bus, XTEST, MIT-SHM, DAMAGE), macOS (AXUIElement, CGEvent),
//! Windows (UI Automation, SendInput). Nothing here starts a process, except
//! `Act::Open`, whose purpose is to start one.

pub mod canvas;
mod page;

use anyhow::Result;
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, ResizeOptions, Resizer};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

/// The error of an act that may have been delivered: it is not sent again.
#[derive(Debug)]
pub struct Unsure;

impl std::fmt::Display for Unsure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the application did not answer, so this may have been done")
    }
}

impl std::error::Error for Unsure {}

/// The desktop's own coordinates, shared by all its displays. A display left of
/// or above the origin has negative ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
    pub fn holds(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Button,
    Link,
    Field,
    Check,
    Radio,
    Menu,
    Item,
    Tab,
    Slider,
    Image,
    Text,
    Terminal,
    Other,
}

/// One control. `id` is stable while the control lives: the platform's own
/// identity for it, hashed, never its position in a walk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Element {
    pub id: u64,
    pub role: Role,
    pub name: String,
    /// Never filled for a `secret` field.
    pub value: Option<String>,
    pub rect: Rect,
    pub window: u64,
    pub pid: u32,
    pub enabled: bool,
    pub focused: bool,
    /// On the screen now; a control in a background tab is not.
    pub showing: bool,
    /// A password field.
    pub secret: bool,
    /// A switch, check box, radio or checked menu command: whether it is on.
    /// `None` for anything that is neither on nor off, and for a mixed one.
    pub on: Option<bool>,
    /// The names of what holds it, outermost first: a group, a table row, or
    /// the menus that lead to a command.
    pub within: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub id: u64,
    pub pid: u32,
    pub app: String,
    pub title: String,
    pub rect: Rect,
    pub focused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tree {
    pub window: Window,
    pub elements: Vec<Element>,
}

/// One display. The main one is first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    pub name: String,
    pub rect: Rect,
    /// Physical pixels per unit of `rect`, in hundredths: 200 on a Retina display.
    pub scale: u32,
}

/// What a window says beyond its controls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// A page in it is still loading.
    pub loading: bool,
    /// Its largest scrolling area has more above what shows.
    pub above: bool,
    /// And more below.
    pub below: bool,
}

/// Text found in pixels, for what the platform does not describe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    pub rect: Rect,
}

/// What a window can become.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    Minimized,
    Maximized,
    Full,
    Normal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum Act {
    /// The control's own action where it has one, else a click at its centre.
    Press { element: u64 },
    Click { x: i32, y: i32, button: Button, count: u8 },
    Move { x: i32, y: i32 },
    Drag { from: (i32, i32), to: (i32, i32), button: Button },
    /// Lines; positive is up, and `across` positive is right.
    Scroll { x: i32, y: i32, lines: i32, across: i32 },
    /// Any Unicode text, whatever the keyboard layout.
    Type { text: String },
    /// One chord, held in order: ["ctrl", "shift", "t"].
    Keys { chord: Vec<String> },
    /// Press keys and keep them down until `Release`. Whoever holds the `Native`
    /// releases them when it is dropped, so no key outlives its holder.
    Hold { chord: Vec<String> },
    Release { chord: Vec<String> },
    /// Replace a field's whole text, or set a slider to a number.
    Set { element: u64, value: String },
    /// Raise a window and give it the keyboard.
    Focus { window: u64 },
    Shape { window: u64, shape: Shape },
    /// Move and size a window.
    Place { window: u64, rect: Rect },
    /// Ask a window to close, as its own close button does.
    Close { window: u64 },
    /// Give one control the keyboard; a background tab comes to the front.
    Reach { element: u64 },
    /// An application by name, or a URL.
    Open { target: String },
}

/// RGBA, row-major, no padding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shot {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

impl Shot {
    /// This picture, made narrower where it is wider than `width`.
    pub fn fit(self, width: u32) -> Result<Shot> {
        if self.w <= width || width == 0 {
            return Ok(self);
        }
        let h = (u64::from(self.h) * u64::from(width) / u64::from(self.w)).max(1) as u32;
        let from = ImageRef::new(self.w, self.h, &self.rgba, PixelType::U8x4)?;
        let mut to = Image::new(width, h, PixelType::U8x4);
        Resizer::new().resize(&from, &mut to, &ResizeOptions::new().use_alpha(false))?;
        Ok(Shot { w: width, h, rgba: to.into_vec() })
    }
}

pub trait Native: Send {
    /// Front first. The `focused` one has the keyboard; none is while a window
    /// that is not listed has it.
    fn windows(&mut self) -> Result<Vec<Window>>;
    /// The controls of one window, the focused one when `None`.
    fn look(&mut self, window: Option<u64>) -> Result<Tree>;
    /// Every terminal on the desktop, background tabs included.
    fn terminals(&mut self) -> Result<Vec<Element>>;
    /// The last `tail` characters of a control's text. Refused for a `secret` one.
    fn text(&mut self, element: u64, tail: usize) -> Result<String>;
    /// Returns once the platform has accepted the events. Refused when the
    /// element is gone.
    fn act(&mut self, act: &Act) -> Result<()>;
    /// The commands in a window's menus, closed ones included, each `within` the
    /// menus that lead to it. Nothing opens on the screen; `Act::Press` runs one.
    fn menu(&mut self, window: Option<u64>) -> Result<Vec<Element>>;
    /// Whether a window's page is loading and whether there is more to scroll
    /// to, as far as the platform says. Cheap enough to ask after every `wait`.
    fn status(&mut self, _window: u64) -> Result<Status> {
        Ok(Status::default())
    }
    /// A control's tooltip or description, empty when it has none. Asked of one
    /// control at a time: no walk reads it.
    fn help(&mut self, _element: u64) -> Result<String> {
        Ok(String::new())
    }
    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot>;
    /// The words in that part of the screen, read on this machine.
    fn read(&mut self, rect: Option<Rect>) -> Result<Vec<Word>>;
    /// Width and height of what `shot(None)` covers, in the units of `Rect`.
    fn screen(&mut self) -> Result<(i32, i32)>;
    fn screens(&mut self) -> Result<Vec<Screen>>;
    /// The window a click at this point would reach.
    fn over(&mut self, x: i32, y: i32) -> Result<Option<u64>>;
    /// Where the pointer is, in the same units.
    fn pointer(&mut self) -> Result<(i32, i32)>;
    /// Time since the person last used the mouse or keyboard. Input sent by
    /// `act` does not count. An error when their input can no longer be seen.
    fn idle(&mut self) -> Result<Duration>;
    /// Sleeps until a window, a control or a terminal's text changes, or the
    /// person uses the mouse or keyboard. A change since the last `wait` returned
    /// counts, so none is lost between a look and a wait. False when `within`
    /// passed first.
    fn wait(&mut self, within: Duration) -> Result<bool>;
    /// Sleeps until pixels of the screen may have changed, at most `within`, and
    /// says where, in the units of `Rect`; empty when none did. A platform that
    /// cannot say where gives the whole screen when `wait` hears a change, and
    /// the reader compares.
    fn damage(&mut self, within: Duration) -> Result<Vec<Rect>> {
        if !self.wait(within)? {
            return Ok(Vec::new());
        }
        let (w, h) = self.screen()?;
        Ok(vec![Rect { x: 0, y: 0, w, h }])
    }
}

/// Gets the word reader ready, which on macOS takes tens of seconds the first
/// time a program uses it. Call it where nothing waits.
pub fn warm() {
    #[cfg(target_os = "macos")]
    objc2::rc::autoreleasepool(|_| macos::text::warm());
}

/// This platform's implementation, connected. Fails with the permission or
/// service that is missing, by name.
pub fn native() -> Result<Box<dyn Native>> {
    #[cfg(target_os = "linux")]
    return Ok(Box::new(linux::Linux::new()?));
    #[cfg(target_os = "macos")]
    return Ok(Box::new(macos::Mac::new()?));
    #[cfg(target_os = "windows")]
    return Ok(Box::new(windows::Windows::new()?));
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    anyhow::bail!("no desktop control on this platform")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_picture_is_made_narrower() {
        let shot = |w: u32, h: u32| Shot { w, h, rgba: vec![9; (w * h * 4) as usize] };
        let small = shot(2880, 1800).fit(1440).unwrap();
        assert_eq!((small.w, small.h, small.rgba.len()), (1440, 900, 1440 * 900 * 4));
        assert_eq!(small.rgba[..4], [9, 9, 9, 9]);
        assert_eq!(shot(800, 600).fit(1440).unwrap(), shot(800, 600));
    }
}
