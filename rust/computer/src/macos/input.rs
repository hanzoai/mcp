//! Synthetic mouse and keyboard. Every event carries [`TAG`] so the idle watch
//! can tell it from the person's.

use super::common::{self, Piece};
use super::rules;
use super::watch::IsSecureEventInputEnabled;
use crate::Button;
use anyhow::{anyhow, bail, Result};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventType, CGMouseButton, CGScrollEventUnit,
};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Written to `kCGEventSourceUserData`.
pub const TAG: i64 = 0x48_41_4e_5a_4f;
/// The longest string one keyboard event reliably carries.
const UNITS: usize = 20;
const GAP: Duration = Duration::from_millis(2);
/// How long a busy system may take to move the pointer.
const ARRIVAL: Duration = Duration::from_millis(500);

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
    /// Keys a `Hold` put down and no `Release` has lifted.
    held: Vec<u16>,
    clicks: rules::Streak,
}

impl Input {
    pub fn new() -> Result<Self> {
        let source = CGEventSource::new(CGEventSourceStateID::Private)
            .ok_or_else(|| anyhow!("no event source: there is no window server session"))?;
        CGEventSource::set_user_data(Some(&source), TAG);
        // Posting must not mute the person's own mouse and keyboard.
        CGEventSource::set_local_events_suppression_interval(Some(&source), 0.0);
        Ok(Self {
            source,
            held: Vec::new(),
            clicks: rules::Streak::default(),
        })
    }

    fn post(event: &CGEvent) {
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
    }

    /// The flags of the modifiers being held down.
    fn flags(&self) -> u64 {
        self.held
            .iter()
            .fold(0, |all, &code| all | rules::flag(code))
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
        CGEvent::set_flags(Some(&event), CGEventFlags(self.flags()));
        Self::post(&event);
        Ok(())
    }

    pub fn pointer(&self) -> Result<(i32, i32)> {
        let event =
            CGEvent::new(None).ok_or_else(|| anyhow!("could not read the pointer position"))?;
        let at = CGEvent::location(Some(&event));
        Ok((at.x.round() as i32, at.y.round() as i32))
    }

    /// Posting only queues the event, so wait until the pointer is there.
    pub fn moved(&self, at: (i32, i32)) -> Result<()> {
        self.mouse(CGEventType::MouseMoved, at, CGMouseButton::Left, 0)?;
        self.arrive(at)
    }

    fn arrive(&self, at: (i32, i32)) -> Result<()> {
        let started = Instant::now();
        loop {
            let now = self.pointer()?;
            if (now.0 - at.0).abs() <= 1 && (now.1 - at.1).abs() <= 1 {
                return Ok(());
            }
            if started.elapsed() > ARRIVAL {
                bail!("the pointer did not reach {at:?}: it is at {now:?}");
            }
            sleep(GAP);
        }
    }

    pub fn click(&mut self, at: (i32, i32), button: Button, count: u8) -> Result<()> {
        let (down, up, _, native) = kinds(button);
        self.moved(at)?;
        for _ in 0..count.max(1) {
            let n = self.clicks.next(Instant::now(), at, button);
            self.mouse(down, at, native, n)?;
            self.mouse(up, at, native, n)?;
        }
        Ok(())
    }

    pub fn drag(&self, from: (i32, i32), to: (i32, i32), button: Button) -> Result<()> {
        let (down, up, dragged, button) = kinds(button);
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
        let moved = moved.and_then(|()| self.arrive(to));
        // The button comes up whatever happened on the way.
        self.mouse(up, to, button, 1)?;
        moved
    }

    /// `lines` positive is up; `across` positive is right. The pointer then
    /// goes back where it was.
    pub fn scroll(&self, at: (i32, i32), lines: i32, across: i32) -> Result<()> {
        let was = self.pointer()?;
        self.moved(at)?;
        // The second wheel counts leftward.
        let event = CGEvent::new_scroll_wheel_event2(
            Some(&self.source),
            CGScrollEventUnit::Line,
            2,
            lines,
            across.saturating_neg(),
            0,
        )
        .ok_or_else(|| anyhow!("could not create a scroll event"))?;
        CGEvent::set_flags(Some(&event), CGEventFlags(self.flags()));
        Self::post(&event);
        // Events arrive in the order posted: the wheel before the move back.
        match crate::page::home(was, at, self.pointer()?) {
            Some(was) => self.moved(was),
            None => Ok(()),
        }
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
        self.key(code, true, self.flags(), text)?;
        self.key(code, false, self.flags(), text)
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

    /// The character each key of the main block types in the current layout.
    fn layout(&self) -> Vec<(u16, u16)> {
        (0..=50)
            .filter_map(|code| {
                let event = CGEvent::new_keyboard_event(Some(&self.source), code, true)?;
                CGEvent::set_flags(Some(&event), CGEventFlags(0));
                let (mut length, mut units) = (0, [0u16; 4]);
                // SAFETY: a live event, and a buffer of the length given.
                unsafe {
                    CGEvent::keyboard_get_unicode_string(
                        Some(&event),
                        units.len() as _,
                        &mut length,
                        units.as_mut_ptr(),
                    )
                };
                (length == 1).then_some((units[0], code))
            })
            .collect()
    }

    /// A letter is the key that types it in the layout in use, so that a
    /// shortcut means the same on any keyboard. Where no key does, as in a
    /// layout of another script, it is the key in that place on a US keyboard.
    fn codes(&self, chord: &[String]) -> Result<Vec<u16>> {
        let layout = self.layout();
        chord
            .iter()
            .map(|key| {
                let mut units = key.encode_utf16();
                let typed = match (units.next(), units.next()) {
                    (Some(unit), None) if unit > 0x20 => {
                        let lower =
                            u8::try_from(unit).map_or(unit, |b| b.to_ascii_lowercase().into());
                        layout
                            .iter()
                            .find(|(u, _)| *u == lower)
                            .map(|&(_, code)| code)
                    }
                    _ => None,
                };
                typed
                    .or_else(|| rules::keycode(key))
                    .ok_or_else(|| anyhow!("unknown key: {key}"))
            })
            .collect()
    }

    /// Put keys down in order and keep them there.
    pub fn hold(&mut self, chord: &[String]) -> Result<()> {
        typing_allowed()?;
        for code in self.codes(chord)? {
            if !self.held.contains(&code) {
                let flags = self.flags() | rules::flag(code);
                self.key(code, true, flags, None)?;
                self.held.push(code);
            }
        }
        Ok(())
    }

    /// Lift those of these keys that are held.
    pub fn release(&mut self, chord: &[String]) -> Result<()> {
        let codes = self.codes(chord)?;
        self.lift(|code| codes.contains(&code))
    }

    /// Keys come up in the reverse of the order they went down.
    fn lift(&mut self, which: impl Fn(u16) -> bool) -> Result<()> {
        for at in (0..self.held.len()).rev() {
            if which(self.held[at]) {
                let code = self.held.remove(at);
                self.key(code, false, self.flags(), None)?;
            }
        }
        Ok(())
    }

    /// Keys go down in order and come up in reverse.
    pub fn chord(&self, chord: &[String]) -> Result<()> {
        typing_allowed()?;
        let codes = self.codes(chord)?;
        let mut flags = self.flags();
        let mut down = 0;
        let pressed = codes.iter().try_for_each(|&code| {
            flags |= rules::flag(code);
            self.key(code, true, flags, None)?;
            down += 1;
            Ok(())
        });
        for &code in codes[..down].iter().rev() {
            // A key that was held before the chord stays down.
            if !self.held.contains(&code) {
                flags &= !rules::flag(code);
                self.key(code, false, flags, None)?;
            }
        }
        pressed
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // Nothing can be reported from here; a key that will not lift is one
        // whose event could not even be made.
        let _ = self.lift(|_| true);
    }
}
