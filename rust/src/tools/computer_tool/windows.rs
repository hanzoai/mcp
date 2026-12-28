//! Windows. Windows, input, capture and text go through `hanzo-computer`; what
//! is left here is what that crate's contract has no word for: the pointer
//! position, the display size, holding a key down, dragging with another button,
//! and managing a window by title.

use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::thread;
use std::time::Duration;
use winapi::shared::minwindef::{BOOL, TRUE};
use winapi::shared::windef::{POINT, RECT};
use winapi::um::winuser::{
    FindWindowW, GetCursorPos, GetSystemMetrics, GetWindowRect, MoveWindow, PostMessageW, SendInput,
    SetCursorPos, SetProcessDPIAware, ShowWindow, INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYEVENTF_KEYUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, SM_CXSCREEN,
    SM_CYSCREEN, SW_MAXIMIZE, SW_MINIMIZE, WM_CLOSE,
};

use super::native::{Control, Extra};
use super::PlatformInfo;

// Virtual key codes
fn get_vk_code(key: &str) -> Option<u8> {
    let code = match key.to_lowercase().as_str() {
        "a" => 0x41, "b" => 0x42, "c" => 0x43, "d" => 0x44, "e" => 0x45, "f" => 0x46,
        "g" => 0x47, "h" => 0x48, "i" => 0x49, "j" => 0x4A, "k" => 0x4B, "l" => 0x4C,
        "m" => 0x4D, "n" => 0x4E, "o" => 0x4F, "p" => 0x50, "q" => 0x51, "r" => 0x52,
        "s" => 0x53, "t" => 0x54, "u" => 0x55, "v" => 0x56, "w" => 0x57, "x" => 0x58,
        "y" => 0x59, "z" => 0x5A,
        "0" => 0x30, "1" => 0x31, "2" => 0x32, "3" => 0x33, "4" => 0x34,
        "5" => 0x35, "6" => 0x36, "7" => 0x37, "8" => 0x38, "9" => 0x39,
        "return" | "enter" => 0x0D,
        "tab" => 0x09,
        "space" => 0x20,
        "backspace" => 0x08,
        "escape" | "esc" => 0x1B,
        "shift" | "shiftleft" => 0x10,
        "ctrl" | "control" | "ctrlleft" => 0x11,
        "alt" | "altleft" => 0x12,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "delete" | "del" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "f1" => 0x70, "f2" => 0x71, "f3" => 0x72, "f4" => 0x73, "f5" => 0x74,
        "f6" => 0x75, "f7" => 0x76, "f8" => 0x77, "f9" => 0x78, "f10" => 0x79,
        "f11" => 0x7A, "f12" => 0x7B,
        _ => return None,
    };
    Some(code)
}

fn send(mut input: INPUT) -> Result<()> {
    // SAFETY: one initialised INPUT and its size.
    if unsafe { SendInput(1, &mut input, std::mem::size_of::<INPUT>() as i32) } != 1 {
        return Err(anyhow!("Windows refused the input (locked screen, UAC prompt or elevated window)"));
    }
    Ok(())
}

fn button(flags: u32) -> Result<()> {
    // SAFETY: INPUT is plain data, and the mouse arm matches its type.
    let input = unsafe {
        let mut input: INPUT = std::mem::zeroed();
        input.type_ = INPUT_MOUSE;
        input.u.mi_mut().dwFlags = flags;
        input
    };
    send(input)
}

pub struct Win32;

pub type WindowsControl = Control<Win32>;

impl Default for Win32 {
    fn default() -> Self {
        // So that pointer and window coordinates are physical pixels, as the
        // crate's are.
        // SAFETY: no arguments.
        unsafe { SetProcessDPIAware() };
        Self
    }
}

impl Extra for Win32 {
    fn platform_info(&self) -> PlatformInfo {
        let mut backends = HashMap::new();
        backends.insert("quartz".to_string(), false);
        backends.insert("xdotool".to_string(), false);
        backends.insert("scrot".to_string(), false);
        backends.insert("win32".to_string(), true);

        PlatformInfo {
            platform: "win32".to_string(),
            native_available: true,
            backends,
        }
    }

    fn mouse_position(&self) -> Result<(i32, i32)> {
        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: `pt` is a valid slot.
        if unsafe { GetCursorPos(&mut pt) } == 0 {
            return Err(anyhow!("Failed to get cursor position"));
        }
        Ok((pt.x, pt.y))
    }

    fn screen_size(&self) -> Result<(i32, i32)> {
        // SAFETY: GetSystemMetrics only reads.
        unsafe { Ok((GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))) }
    }

    fn key(&self, key: &str, down: bool) -> Result<()> {
        let vk = get_vk_code(key).ok_or_else(|| anyhow!("Unknown key: {}", key))?;
        // SAFETY: INPUT is plain data, and the keyboard arm matches its type.
        let input = unsafe {
            let mut input: INPUT = std::mem::zeroed();
            input.type_ = INPUT_KEYBOARD;
            let ki = input.u.ki_mut();
            ki.wVk = vk.into();
            ki.dwFlags = if down { 0 } else { KEYEVENTF_KEYUP };
            input
        };
        send(input)
    }

    fn drag(&self, start: (i32, i32), end: (i32, i32), name: &str) -> Result<()> {
        let (down, up) = match name {
            "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
            other => return Err(anyhow!("unknown mouse button: {other}")),
        };
        // SAFETY: any coordinates are accepted.
        unsafe { SetCursorPos(start.0, start.1) };
        button(down)?;
        let steps = ((end.0 - start.0).abs().max((end.1 - start.1).abs()) / 10).clamp(1, 100);
        for i in 1..=steps {
            // SAFETY: any coordinates are accepted.
            unsafe { SetCursorPos(start.0 + (end.0 - start.0) * i / steps, start.1 + (end.1 - start.1) * i / steps) };
            thread::sleep(Duration::from_millis(1));
        }
        button(up)
    }

    fn minimize_window(&self, title: &str) -> Result<bool> {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_MINIMIZE);
                return Ok(true);
            }
        }

        Ok(false)
    }

    fn maximize_window(&self, title: &str) -> Result<bool> {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_MAXIMIZE);
                return Ok(true);
            }
        }

        Ok(false)
    }

    fn resize_window(&self, title: &str, width: i32, height: i32) -> Result<bool> {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
            if !hwnd.is_null() {
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                GetWindowRect(hwnd, &mut rect);
                MoveWindow(hwnd, rect.left, rect.top, width, height, TRUE as BOOL);
                return Ok(true);
            }
        }

        Ok(false)
    }

    fn move_window(&self, title: &str, x: i32, y: i32) -> Result<bool> {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
            if !hwnd.is_null() {
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                GetWindowRect(hwnd, &mut rect);
                let width = rect.right - rect.left;
                let height = rect.bottom - rect.top;
                MoveWindow(hwnd, x, y, width, height, TRUE as BOOL);
                return Ok(true);
            }
        }

        Ok(false)
    }

    fn close_window(&self, title: &str) -> Result<bool> {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
            if !hwnd.is_null() {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                return Ok(true);
            }
        }

        Ok(false)
    }
}
