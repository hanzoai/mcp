//! The commands of a window's menus, open or not, from the menu handle Win32
//! keeps for it. Posting a command's id to the window runs it with nothing
//! opening on the screen.
//!
//! An application that draws its own menus has no such handle, and UI
//! Automation knows a menu's items only while it is open.

use super::rules;
use super::system;
use ::windows::core::PWSTR;
use ::windows::Win32::Foundation::{LPARAM, WPARAM};
use ::windows::Win32::UI::WindowsAndMessaging::{
    GetMenu, GetMenuItemCount, GetMenuItemInfoW, PostMessageW, HMENU, MENUITEMINFOW, MFS_CHECKED,
    MFS_DISABLED, MFT_SEPARATOR, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU,
    WM_COMMAND,
};
use anyhow::{bail, Result};

const DEPTH: usize = 5;
const ITEMS: usize = 2000;

pub struct Command {
    /// The id the window is sent.
    pub number: u32,
    pub name: String,
    pub within: Vec<String>,
    pub enabled: bool,
    pub checked: bool,
}

fn read(menu: HMENU, within: &[String], out: &mut Vec<Command>) {
    // SAFETY: a menu handle; a dead one has no items.
    let count = unsafe { GetMenuItemCount(Some(menu)) };
    for position in 0..count.max(0) as u32 {
        if out.len() >= ITEMS {
            return;
        }
        let mut text = [0u16; 256];
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_STRING,
            dwTypeData: PWSTR(text.as_mut_ptr()),
            cch: text.len() as u32,
            ..Default::default()
        };
        // SAFETY: `info` carries its size and the length of its text buffer.
        if unsafe { GetMenuItemInfoW(menu, position, true, &mut info) }.is_err() {
            continue;
        }
        if info.fType.0 & MFT_SEPARATOR.0 != 0 {
            continue;
        }
        let length = (info.cch as usize).min(text.len());
        let name = rules::menu_label(&String::from_utf16_lossy(&text[..length]));
        // An item drawn by its application has no text to name it by.
        if name.is_empty() {
            continue;
        }
        if !info.hSubMenu.is_invalid() {
            if within.len() < DEPTH {
                let mut within = within.to_vec();
                within.push(name);
                read(info.hSubMenu, &within, out);
            }
            continue;
        }
        out.push(Command {
            number: info.wID,
            name,
            within: within.to_vec(),
            enabled: info.fState.0 & MFS_DISABLED.0 == 0,
            checked: info.fState.0 & MFS_CHECKED.0 != 0,
        });
    }
}

pub fn commands(window: u64) -> Result<Vec<Command>> {
    // SAFETY: any handle is accepted.
    let bar = unsafe { GetMenu(system::hwnd(window)) };
    if bar.is_invalid() {
        bail!("this application draws its own menus: their commands exist only while one is open");
    }
    let mut out = Vec::new();
    read(bar, &[], &mut out);
    Ok(out)
}

pub fn run(window: u64, number: u32) -> Result<()> {
    let window = system::hwnd(window);
    if system::elevated(system::owner(window).0) {
        bail!(system::ELEVATED);
    }
    // SAFETY: a command message carries only the id.
    unsafe { PostMessageW(Some(window), WM_COMMAND, WPARAM(number as usize), LPARAM(0)) }?;
    Ok(())
}
