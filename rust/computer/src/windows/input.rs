//! `SendInput`. Windows marks these events injected, which is how the idle watch
//! tells them from the person's.

use super::common::{self, Piece};
use super::{rules, system};
use crate::Button;
use ::windows::Win32::Foundation::POINT;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, WindowFromPoint, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WHEEL_DELTA,
};
use anyhow::{anyhow, bail, Result};
use std::thread::sleep;
use std::time::Duration;

const GAP: Duration = Duration::from_millis(2);
/// Events per `SendInput` call when typing.
const BATCH: usize = 64;

fn send(inputs: &[INPUT]) -> Result<()> {
    // SAFETY: a slice of initialised INPUT structures and the size of one.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        bail!("Windows refused the input: a UAC prompt or the lock screen is up, or another program is blocking input");
    }
    Ok(())
}

fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn keyboard(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// UIPI drops the events without saying so; refuse first.
fn open_to_us(window: ::windows::Win32::Foundation::HWND) -> Result<()> {
    if system::elevated(system::owner(window).0) {
        bail!(system::ELEVATED);
    }
    Ok(())
}

fn position(x: i32, y: i32) -> INPUT {
    // SAFETY: GetSystemMetrics only reads.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    mouse(
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        rules::normalize(x, left, width),
        rules::normalize(y, top, height),
        0,
    )
}

fn flags(button: Button) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    match button {
        Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    }
}

/// Move there, after checking that the window under the point takes our input.
fn over((x, y): (i32, i32)) -> Result<()> {
    // SAFETY: any point is valid.
    open_to_us(unsafe { WindowFromPoint(POINT { x, y }) })?;
    send(&[position(x, y)])
}

pub fn pointer() -> Result<(i32, i32)> {
    let mut at = POINT::default();
    // SAFETY: `at` is a valid slot.
    unsafe { GetCursorPos(&mut at) }?;
    Ok((at.x, at.y))
}

pub fn moved(at: (i32, i32)) -> Result<()> {
    over(at)
}

pub fn click(at: (i32, i32), button: Button, count: u8) -> Result<()> {
    let (down, up) = flags(button);
    over(at)?;
    for _ in 0..count.max(1) {
        send(&[mouse(down, 0, 0, 0), mouse(up, 0, 0, 0)])?;
    }
    Ok(())
}

pub fn drag(from: (i32, i32), to: (i32, i32)) -> Result<()> {
    let (down, up) = flags(Button::Left);
    over(from)?;
    send(&[mouse(down, 0, 0, 0)])?;
    let steps = ((to.0 - from.0).abs().max((to.1 - from.1).abs()) / 10).clamp(1, 100);
    let moved = (1..=steps).try_for_each(|i| {
        sleep(GAP);
        send(&[position(
            from.0 + (to.0 - from.0) * i / steps,
            from.1 + (to.1 - from.1) * i / steps,
        )])
    });
    // The button comes up whatever happened on the way.
    send(&[mouse(up, 0, 0, 0)])?;
    moved
}

pub fn scroll(at: (i32, i32), lines: i32) -> Result<()> {
    over(at)?;
    send(&[mouse(
        MOUSEEVENTF_WHEEL,
        0,
        0,
        lines.saturating_mul(WHEEL_DELTA as i32),
    )])
}

fn tap(vk: u16) -> [INPUT; 2] {
    [
        keyboard(vk, 0, KEYBD_EVENT_FLAGS(0)),
        keyboard(vk, 0, KEYEVENTF_KEYUP),
    ]
}

pub fn text(text: &str) -> Result<()> {
    // SAFETY: no arguments.
    open_to_us(unsafe { GetForegroundWindow() })?;
    let mut inputs = Vec::new();
    for piece in common::pieces(text) {
        match piece {
            Piece::Return => inputs.extend(tap(0x0d)),
            Piece::Tab => inputs.extend(tap(0x09)),
            Piece::Text(run) => {
                for unit in run.encode_utf16() {
                    inputs.push(keyboard(0, unit, KEYEVENTF_UNICODE));
                    inputs.push(keyboard(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
            }
        }
    }
    for batch in inputs.chunks(BATCH) {
        send(batch)?;
        sleep(GAP);
    }
    Ok(())
}

/// A key by name, or a character on the current layout with the shift state that
/// character needs.
fn resolve(name: &str) -> Result<Vec<(u16, bool)>> {
    if let Some(key) = rules::key(name) {
        return Ok(vec![key]);
    }
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        bail!("unknown key: {name}")
    };
    // Lower case so that "T" in a chord means the T key, not Shift+T.
    let c = c.to_ascii_lowercase();
    let unit = u16::try_from(u32::from(c)).map_err(|_| anyhow!("unknown key: {name}"))?;
    // SAFETY: any UTF-16 unit is accepted.
    let scan = unsafe { VkKeyScanW(unit) };
    if scan == -1 {
        bail!("the keyboard layout has no key for {name}");
    }
    let [vk, shift] = (scan as u16).to_le_bytes();
    let mut keys = Vec::new();
    for (bit, modifier) in [(1, "shift"), (2, "ctrl"), (4, "alt")] {
        if shift & bit != 0 {
            keys.extend(rules::key(modifier));
        }
    }
    keys.push((u16::from(vk), false));
    Ok(keys)
}

/// Keys go down in order and come up in reverse.
pub fn chord(chord: &[String]) -> Result<()> {
    // SAFETY: no arguments.
    open_to_us(unsafe { GetForegroundWindow() })?;
    let mut keys = Vec::new();
    for name in chord {
        keys.extend(resolve(name)?);
    }
    let event = |&(vk, extended): &(u16, bool), up: bool| {
        let mut flags = if extended {
            KEYEVENTF_EXTENDEDKEY
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
        if up {
            flags |= KEYEVENTF_KEYUP;
        }
        keyboard(vk, 0, flags)
    };
    let downs = keys.iter().map(|k| event(k, false));
    let ups = keys.iter().rev().map(|k| event(k, true));
    // One call, so nothing of the person's can fall inside the chord.
    send(&downs.chain(ups).collect::<Vec<_>>())
}
