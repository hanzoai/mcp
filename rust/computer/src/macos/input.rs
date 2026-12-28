//! Synthetic mouse and keyboard. Every event carries [`TAG`] so the idle watch
//! can tell it from the person's.

use super::common::{self, Piece};
use super::rules;
use crate::Button;
use anyhow::{anyhow, bail, Result};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventType, CGMouseButton, CGScrollEventUnit,
};
use std::thread::sleep;
use std::time::Duration;

/// Written to `kCGEventSourceUserData`.
pub const TAG: i64 = 0x48_41_4e_5a_4f;
/// The longest string one keyboard event reliably carries.
const UNITS: usize = 20;
const GAP: Duration = Duration::from_millis(2);

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

fn typing_allowed() -> Result<()> {
    // SAFETY: takes no arguments and only reads a global flag.
    if unsafe { IsSecureEventInputEnabled() } != 0 {
        bail!("secure keyboard entry is on (a password field has the keyboard, or an application left it on): typing is refused");
    }
    Ok(())
}

fn kinds(button: Button) -> (CGEventType, CGEventType, CGEventType, CGMouseButton) {
    match button {
        Button::Left => (
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseUp,
            CGEventType::LeftMouseDragged,
            CGMouseButton::Left,
        ),
        Button::Right => (
            CGEventType::RightMouseDown,
            CGEventType::RightMouseUp,
            CGEventType::RightMouseDragged,
            CGMouseButton::Right,
        ),
        Button::Middle => (
            CGEventType::OtherMouseDown,
            CGEventType::OtherMouseUp,
            CGEventType::OtherMouseDragged,
            CGMouseButton::Center,
        ),
    }
}

fn point((x, y): (i32, i32)) -> CGPoint {
    CGPoint {
        x: x.into(),
        y: y.into(),
    }
}

pub struct Input {
    source: CFRetained<CGEventSource>,
}

impl Input {
    pub fn new() -> Result<Self> {
        let source = CGEventSource::new(CGEventSourceStateID::Private)
            .ok_or_else(|| anyhow!("no event source: there is no window server session"))?;
        CGEventSource::set_user_data(Some(&source), TAG);
        // Posting must not mute the person's own mouse and keyboard.
        CGEventSource::set_local_events_suppression_interval(Some(&source), 0.0);
        Ok(Self { source })
    }

    fn post(event: &CGEvent) {
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
    }

    fn mouse(
        &self,
        kind: CGEventType,
        at: (i32, i32),
        button: CGMouseButton,
        clicks: i64,
    ) -> Result<()> {
        let event = CGEvent::new_mouse_event(Some(&self.source), kind, point(at), button)
            .ok_or_else(|| anyhow!("could not create a mouse event"))?;
        if clicks > 0 {
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::MouseEventClickState,
                clicks,
            );
        }
        Self::post(&event);
        Ok(())
    }

    pub fn pointer(&self) -> Result<(i32, i32)> {
        let event =
            CGEvent::new(None).ok_or_else(|| anyhow!("could not read the pointer position"))?;
        let at = CGEvent::location(Some(&event));
        Ok((at.x.round() as i32, at.y.round() as i32))
    }

    pub fn moved(&self, at: (i32, i32)) -> Result<()> {
        self.mouse(CGEventType::MouseMoved, at, CGMouseButton::Left, 0)
    }

    pub fn click(&self, at: (i32, i32), button: Button, count: u8) -> Result<()> {
        let (down, up, _, button) = kinds(button);
        self.moved(at)?;
        for n in 1..=count.max(1) {
            self.mouse(down, at, button, n.into())?;
            self.mouse(up, at, button, n.into())?;
        }
        Ok(())
    }

    pub fn drag(&self, from: (i32, i32), to: (i32, i32)) -> Result<()> {
        let (down, up, dragged, button) = kinds(Button::Left);
        self.moved(from)?;
        self.mouse(down, from, button, 1)?;
        let steps = ((to.0 - from.0).abs().max((to.1 - from.1).abs()) / 10).clamp(1, 100);
        let moved = (1..=steps).try_for_each(|i| {
            sleep(GAP);
            let at = (
                from.0 + (to.0 - from.0) * i / steps,
                from.1 + (to.1 - from.1) * i / steps,
            );
            self.mouse(dragged, at, button, 1)
        });
        // The button comes up whatever happened on the way.
        self.mouse(up, to, button, 1)?;
        moved
    }

    pub fn scroll(&self, at: (i32, i32), lines: i32) -> Result<()> {
        self.moved(at)?;
        let event = CGEvent::new_scroll_wheel_event2(
            Some(&self.source),
            CGScrollEventUnit::Line,
            1,
            lines,
            0,
            0,
        )
        .ok_or_else(|| anyhow!("could not create a scroll event"))?;
        Self::post(&event);
        Ok(())
    }

    fn key(&self, code: u16, down: bool, flags: u64, text: Option<&[u16]>) -> Result<()> {
        let event = CGEvent::new_keyboard_event(Some(&self.source), code, down)
            .ok_or_else(|| anyhow!("could not create a keyboard event"))?;
        CGEvent::set_flags(Some(&event), CGEventFlags(flags));
        if let Some(units) = text {
            // SAFETY: the pointer and length describe `units`, which outlives the call.
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(&event), units.len() as _, units.as_ptr())
            };
        }
        Self::post(&event);
        Ok(())
    }

    fn tap(&self, code: u16, text: Option<&[u16]>) -> Result<()> {
        self.key(code, true, 0, text)?;
        self.key(code, false, 0, text)
    }

    pub fn text(&self, text: &str) -> Result<()> {
        typing_allowed()?;
        for piece in common::pieces(text) {
            match piece {
                Piece::Return => self.tap(0x24, None)?,
                Piece::Tab => self.tap(0x30, None)?,
                Piece::Text(run) => {
                    for units in common::chunks(run, UNITS) {
                        self.tap(0, Some(&units))?;
                        sleep(GAP);
                    }
                }
            }
        }
        Ok(())
    }

    /// Keys go down in order and come up in reverse.
    pub fn chord(&self, chord: &[String]) -> Result<()> {
        typing_allowed()?;
        let codes = chord
            .iter()
            .map(|k| rules::keycode(k).ok_or_else(|| anyhow!("unknown key: {k}")))
            .collect::<Result<Vec<_>>>()?;
        let mut flags = 0;
        let mut held = 0;
        let pressed = codes.iter().try_for_each(|&code| {
            flags |= rules::flag(code);
            self.key(code, true, flags, None)?;
            held += 1;
            Ok(())
        });
        for &code in codes[..held].iter().rev() {
            flags &= !rules::flag(code);
            self.key(code, false, flags, None)?;
        }
        pressed
    }
}
