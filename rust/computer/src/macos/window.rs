//! Moving, sizing and closing a window, and finding the one under a point.

use super::ax::{self, Ax};
use super::{app, common, rules, screen, walk};
use crate::Rect;
use anyhow::{anyhow, bail, Result};
use objc2_application_services::AXError;
use std::thread::sleep;
use std::time::{Duration, Instant};

fn done(error: AXError, what: &str) -> Result<()> {
    if error != AXError::Success {
        bail!("could not {what}: {}", ax::describe(error));
    }
    Ok(())
}

pub fn flag(window: &Ax, name: &'static str, on: bool) -> Result<()> {
    done(window.set_boolean(name, on), "change the window")
}

pub fn place(window: &Ax, rect: Rect) -> Result<()> {
    if rect.w <= 0 || rect.h <= 0 {
        bail!("a window cannot be {}x{}", rect.w, rect.h);
    }
    done(window.set_point(rect.x, rect.y), "move the window")?;
    done(window.set_size(rect.w, rect.h), "size the window")?;
    // The first move is held back where the old size would not fit.
    done(window.set_point(rect.x, rect.y), "move the window")
}

fn frame(element: &Ax) -> Rect {
    walk::rect(
        element.attr("AXPosition").ok().as_ref(),
        element.attr("AXSize").ok().as_ref(),
    )
}

/// macOS has no maximized state: give the window all of its display that the
/// menu bar and the Dock leave free.
pub fn maximize(window: &Ax, pid: u32, now: Rect) -> Result<()> {
    let (x, y) = now.center();
    let displays = screen::displays()?;
    let display = displays
        .iter()
        .find(|s| s.rect.holds(x, y))
        .or_else(|| displays.first())
        .ok_or_else(|| anyhow!("there is no display"))?
        .rect;
    let bar = Ax::app(pid).element("AXMenuBar").map_or(0, |m| frame(&m).h);
    let dock = app::dock().and_then(|pid| {
        Ax::app(pid)
            .elements("AXChildren")
            .unwrap_or_default()
            .iter()
            .find(|c| c.string("AXRole").as_deref() == Some("AXList"))
            .map(frame)
    });
    place(window, rules::usable(display, bar, dock))
}

/// How long a window may take to get where it was sent, full screen included.
const ARRIVAL: Duration = Duration::from_secs(5);
/// An animation is over once nothing has moved for this long.
const STILL: Duration = Duration::from_millis(120);

/// Wait until the window server shows what was asked for, unchanged for `still`.
/// `there` is given whether the window is on screen, and where.
pub fn arrived(number: u32, still: Duration, there: impl Fn(bool, Rect) -> bool) -> Result<()> {
    let started = Instant::now();
    let mut since: Option<(Instant, bool, Rect)> = None;
    loop {
        // One that is off screen with no title is not listed at all.
        let (shown, rect) =
            app::one(number).map_or((false, Rect::default()), |w| (w.onscreen, w.rect));
        if there(shown, rect) {
            match since {
                Some((from, was, at)) if was == shown && at == rect => {
                    if from.elapsed() >= still {
                        return Ok(());
                    }
                }
                _ => since = Some((Instant::now(), shown, rect)),
            }
            if still.is_zero() {
                return Ok(());
            }
        } else {
            since = None;
        }
        if started.elapsed() > ARRIVAL {
            bail!("the window did not get there: it is at {rect:?}, on screen: {shown}");
        }
        sleep(Duration::from_millis(5));
    }
}

/// Wait for the window server to show the frame the application reports.
pub fn caught_up(window: &Ax, number: u32) -> Result<()> {
    arrived(number, Duration::ZERO, |_, rect| rect == frame(window))
}

/// Wait out the animation of a window leaving or returning.
pub fn settled(number: u32, there: impl Fn(bool, Rect) -> bool) -> Result<()> {
    arrived(number, STILL, there)
}

/// Press the window's own close button.
pub fn close(window: &Ax) -> Result<()> {
    let button = window
        .element("AXCloseButton")
        .ok_or_else(|| anyhow!("this window has no close button"))?;
    match button.perform("AXPress") {
        // A window that asks before closing answers late.
        AXError::Success | AXError::CannotComplete => Ok(()),
        error => done(error, "close the window"),
    }
}

/// The window a click at this point would reach; `None` over the desktop, the
/// menu bar or the Dock.
pub fn over(x: i32, y: i32) -> Option<u64> {
    let element = Ax::system().at(x, y)?;
    let window = element
        .element("AXWindow")
        .or_else(|| (element.string("AXRole").as_deref() == Some("AXWindow")).then_some(element))?;
    Some(common::id(window.pid()?, window.window_number()?.into()))
}
