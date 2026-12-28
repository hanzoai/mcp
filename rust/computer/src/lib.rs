//! Native desktop control. One trait, one implementation per platform:
//! Linux (AT-SPI over D-Bus, XTEST, MIT-SHM), macOS (AXUIElement, CGEvent),
//! Windows (UI Automation, SendInput). Nothing here starts a process, except
//! `Act::Open`, whose purpose is to start one.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

/// Screen pixels, origin at the top left of the main display.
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
    Drag { from: (i32, i32), to: (i32, i32) },
    /// Lines; positive is up.
    Scroll { x: i32, y: i32, lines: i32 },
    /// Any Unicode text, whatever the keyboard layout.
    Type { text: String },
    /// One chord, held in order: ["ctrl", "shift", "t"].
    Keys { chord: Vec<String> },
    /// Raise a window and give it the keyboard.
    Focus { window: u64 },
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

pub trait Native: Send {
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
    fn shot(&mut self, rect: Option<Rect>) -> Result<Shot>;
    /// Width and height of what `shot(None)` covers, in the units of `Rect`.
    fn screen(&mut self) -> Result<(i32, i32)>;
    /// Where the pointer is, in the same units.
    fn pointer(&mut self) -> Result<(i32, i32)>;
    /// Time since the person last used the mouse or keyboard. Input sent by
    /// `act` does not count.
    fn idle(&mut self) -> Result<Duration>;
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
