//! Keyboard and mouse over XTEST. Every event is written down before it is
//! sent, so the watcher does not take it for the person's.

use super::watch::Sent;
use super::Linux;
use crate::Button;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;
use std::time::Duration;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{self, ConnectionExt as _};
use x11rb::protocol::xtest::ConnectionExt as _;

const PRESS: u8 = xproto::KEY_PRESS_EVENT;
const RELEASE: u8 = xproto::KEY_RELEASE_EVENT;
const DOWN: u8 = xproto::BUTTON_PRESS_EVENT;
const UP: u8 = xproto::BUTTON_RELEASE_EVENT;
const MOTION: u8 = xproto::MOTION_NOTIFY_EVENT;
const SHIFT: u32 = 0xffe1;
/// The most scroll steps one act sends.
const STEPS: u32 = 200;

fn number(button: Button) -> u8 {
    match button {
        Button::Left => 1,
        Button::Middle => 2,
        Button::Right => 3,
    }
}

/// The core keyboard map, and the keycodes nothing uses.
struct Keys {
    per: usize,
    map: HashMap<u32, (u8, bool)>,
    spare: Vec<u8>,
}

impl Linux {
    fn fake(&self, kind: u8, detail: u8, x: i32, y: i32) -> Result<()> {
        // The server keeps the pointer on the screen; this only fits the wire type.
        let coord = |v: i32| v.clamp(0, i32::from(i16::MAX)) as i16;
        let (x, y) = (coord(x), coord(y));
        if matches!(kind, PRESS | DOWN) {
            self.ears.watch.sending(Sent { kind, detail, at: (0, 0) });
        } else if kind == MOTION {
            // What is heard back is what was asked, not where the pointer stops.
            self.ears.watch.sending(Sent { kind, detail: 0, at: (x.into(), y.into()) });
        }
        self.x.xtest_fake_input(kind, detail, 0, self.root, x, y, 0)?;
        Ok(())
    }

    /// Everything sent so far has been processed by the server.
    pub(super) fn settle(&self) -> Result<()> {
        self.x.get_input_focus()?.reply()?;
        Ok(())
    }

    pub(super) fn click(&self, x: i32, y: i32, button: Button, count: u8) -> Result<()> {
        self.fake(MOTION, 0, x, y)?;
        for _ in 0..count.max(1) {
            self.fake(DOWN, number(button), 0, 0)?;
            self.fake(UP, number(button), 0, 0)?;
        }
        self.settle()
    }

    pub(super) fn point(&self, x: i32, y: i32) -> Result<()> {
        self.fake(MOTION, 0, x, y)?;
        self.settle()
    }

    pub(super) fn drag(&self, from: (i32, i32), to: (i32, i32), button: Button) -> Result<()> {
        self.fake(MOTION, 0, from.0, from.1)?;
        self.fake(DOWN, number(button), 0, 0)?;
        // Toolkits start a drag only after several motions past a threshold.
        let moved = (1..=8).try_for_each(|i| {
            std::thread::sleep(Duration::from_millis(8));
            let step = |a: i32, b: i32| a + (b - a) * i / 8;
            self.fake(MOTION, 0, step(from.0, to.0), step(from.1, to.1))?;
            self.settle()
        });
        self.fake(UP, number(button), 0, 0)?;
        self.settle()?;
        moved
    }

    /// Where the pointer is.
    pub(super) fn at(&self) -> Result<(i32, i32)> {
        let p = self.x.query_pointer(self.root)?.reply()?;
        Ok((i32::from(p.root_x), i32::from(p.root_y)))
    }

    /// The wheel turns under the pointer, which then goes back where it was.
    pub(super) fn scroll(&self, x: i32, y: i32, lines: i32, across: i32) -> Result<()> {
        let was = self.at()?;
        self.fake(MOTION, 0, x, y)?;
        // Wheel buttons: up, down, left, right.
        for (steps, forward, back) in [(lines, 4, 5), (across, 7, 6)] {
            let button = if steps > 0 { forward } else { back };
            for _ in 0..steps.unsigned_abs().min(STEPS) {
                self.fake(DOWN, button, 0, 0)?;
                self.fake(UP, button, 0, 0)?;
            }
        }
        self.settle()?;
        match crate::page::home(was, (x, y), self.at()?) {
            Some((x, y)) => self.point(x, y),
            None => Ok(()),
        }
    }

    fn map(&self) -> Result<Keys> {
        let s = self.x.setup();
        let (low, high) = (s.min_keycode, s.max_keycode);
        let r = self.x.get_keyboard_mapping(low, high - low + 1)?.reply()?;
        let per = usize::from(r.keysyms_per_keycode);
        let (mut map, mut spare) = (HashMap::new(), Vec::new());
        for (i, syms) in r.keysyms.chunks(per.max(1)).enumerate() {
            let code = low + i as u8;
            if syms.iter().all(|s| *s == 0) {
                spare.push(code);
            }
            for (level, sym) in syms.iter().take(2).enumerate().filter(|(_, s)| **s != 0) {
                map.entry(*sym).or_insert((code, level == 1));
            }
        }
        Ok(Keys { per, map, spare })
    }

    fn tap(&self, code: u8, shift: Option<u8>) -> Result<()> {
        // A Shift that is being held is left down.
        let shift = shift.filter(|s| !self.held.contains(s));
        if let Some(s) = shift {
            self.fake(PRESS, s, 0, 0)?;
        }
        self.fake(PRESS, code, 0, 0)?;
        self.fake(RELEASE, code, 0, 0)?;
        if let Some(s) = shift {
            self.fake(RELEASE, s, 0, 0)?;
        }
        Ok(())
    }

    pub(super) fn kind(&self, text: &str) -> Result<()> {
        let keys = self.map()?;
        let shift = keys.map.get(&SHIFT).map(|k| k.0).ok_or_else(|| anyhow!("the keyboard has no Shift key"))?;
        let locked = u16::from(self.x.query_pointer(self.root)?.reply()?.mask) & 2 != 0;
        let syms: Vec<(char, u32)> = text.chars().map(|c| (c, keysym(c))).collect();
        let mut rest = syms.as_slice();
        while !rest.is_empty() {
            // As much text as the spare keycodes can cover in one remap.
            let mut extra: Vec<u32> = Vec::new();
            let mut n = 0;
            for (_, s) in rest {
                if !keys.map.contains_key(s) && !extra.contains(s) {
                    if extra.len() == keys.spare.len() {
                        break;
                    }
                    extra.push(*s);
                }
                n += 1;
            }
            if n == 0 {
                bail!("the keyboard has no free key to type {:?} with", rest[0].0);
            }
            for (sym, code) in extra.iter().zip(&keys.spare) {
                self.x.change_keyboard_mapping(1, *code, keys.per as u8, &vec![*sym; keys.per])?;
            }
            if !extra.is_empty() {
                self.settle()?;
                std::thread::sleep(Duration::from_millis(15));
            }
            let sent = (|| -> Result<()> {
                for (c, s) in &rest[..n] {
                    match keys.map.get(s) {
                        Some((code, up)) => {
                            self.tap(*code, (*up != (locked && c.is_alphabetic())).then_some(shift))?;
                        }
                        None => {
                            let at = extra.iter().position(|e| e == s).unwrap_or(0);
                            self.tap(keys.spare[at], None)?;
                        }
                    }
                }
                self.settle()
            })();
            if !extra.is_empty() {
                // The application reads the map after the event; give it that time.
                std::thread::sleep(Duration::from_millis(40));
                for code in &keys.spare[..extra.len()] {
                    self.x.change_keyboard_mapping(1, *code, keys.per as u8, &vec![0; keys.per])?;
                }
                self.settle()?;
            }
            sent?;
            rest = &rest[n..];
        }
        Ok(())
    }

    fn codes(&self, chord: &[String]) -> Result<Vec<u8>> {
        let keys = self.map()?;
        chord
            .iter()
            .map(|k| {
                let sym = named(k).ok_or_else(|| anyhow!("no key is called {k:?}"))?;
                keys.map.get(&sym).map(|c| c.0).ok_or_else(|| anyhow!("this keyboard has no {k:?} key"))
            })
            .collect()
    }

    pub(super) fn chord(&self, chord: &[String]) -> Result<()> {
        let codes = self.codes(chord)?;
        let mut sent = Ok(());
        for code in &codes {
            sent = sent.and_then(|()| self.fake(PRESS, *code, 0, 0));
        }
        // Released whatever happened above: a held key outlives this process.
        for code in codes.iter().rev().filter(|c| !self.held.contains(c)) {
            self.fake(RELEASE, *code, 0, 0)?;
        }
        self.settle()?;
        sent
    }

    pub(super) fn hold(&mut self, chord: &[String]) -> Result<()> {
        for code in self.codes(chord)? {
            if !self.held.contains(&code) {
                // Recorded first, so it is released even if the send half fails.
                self.held.push(code);
                self.fake(PRESS, code, 0, 0)?;
            }
        }
        self.settle()
    }

    pub(super) fn release(&mut self, chord: &[String]) -> Result<()> {
        for code in self.codes(chord)?.into_iter().rev() {
            self.fake(RELEASE, code, 0, 0)?;
            self.held.retain(|h| *h != code);
        }
        self.settle()
    }

    /// Every held key goes up.
    pub(super) fn drop_keys(&mut self) -> Result<()> {
        while let Some(code) = self.held.pop() {
            self.fake(RELEASE, code, 0, 0)?;
        }
        self.settle()
    }
}

fn keysym(c: char) -> u32 {
    match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        ' '..='~' | '\u{a0}'..='\u{ff}' => c as u32,
        _ => 0x0100_0000 | c as u32,
    }
}

fn named(key: &str) -> Option<u32> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(keysym(c.to_ascii_lowercase()));
    }
    let k = key.to_ascii_lowercase();
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some(0xffbd + n);
    }
    Some(match k.as_str() {
        "ctrl" | "control" => 0xffe3,
        "shift" => SHIFT,
        "alt" | "option" => 0xffe9,
        "super" | "cmd" | "command" | "meta" | "win" => 0xffeb,
        "enter" | "return" => 0xff0d,
        "esc" | "escape" => 0xff1b,
        "tab" => 0xff09,
        "space" => 0x20,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "insert" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        _ => return None,
    })
}

pub(super) fn open(target: &str) -> Result<()> {
    let target = target.trim();
    if target.is_empty() || target.starts_with('-') {
        bail!("nothing to open");
    }
    let mut run = if target.contains("://") || target.ends_with(".desktop") {
        let mut c = std::process::Command::new(if target.contains("://") { "xdg-open" } else { "gtk-launch" });
        c.arg(target);
        c
    } else {
        std::process::Command::new(target)
    };
    let mut child = run
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("cannot open {target}"))?;
    // Collected when it ends, so it leaves no zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_names() {
        assert_eq!(named("ctrl"), Some(0xffe3));
        assert_eq!(named("F5"), Some(0xffc2));
        assert_eq!(named("T"), Some(u32::from('t')));
        assert_eq!(named("nope"), None);
    }

    #[test]
    fn text_maps_to_keysyms() {
        assert_eq!(keysym('a'), 0x61);
        assert_eq!(keysym('é'), 0xe9);
        assert_eq!(keysym('你'), 0x0100_4f60);
        assert_eq!(keysym('\n'), 0xff0d);
    }

    #[test]
    fn an_option_is_not_a_program() {
        assert!(open("--help").is_err() && open("  ").is_err());
    }
}
