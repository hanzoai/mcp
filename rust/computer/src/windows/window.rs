//! Moving, sizing and closing a window, finding the one under a point, and the
//! monitors.

use super::system;
use crate::{Rect, Screen, Shape};
use ::windows::core::BOOL;
use ::windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use ::windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, IsHungAppWindow, IsIconic, IsWindow, IsZoomed, PostMessageW, SetWindowPos,
    ShowWindow, WindowFromPoint, GA_ROOT, MONITORINFOF_PRIMARY, SC_CLOSE, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WM_SYSCOMMAND,
};
use anyhow::{bail, Result};

/// A window that will answer and will take messages from this process.
fn ours(window: u64) -> Result<HWND> {
    let handle = system::hwnd(window);
    // SAFETY: any handle is accepted.
    unsafe {
        if !IsWindow(Some(handle)).as_bool() {
            bail!("the window is gone");
        }
        if IsHungAppWindow(handle).as_bool() {
            bail!("the window is not responding");
        }
    }
    if system::elevated(system::owner(handle).0) {
        bail!(system::ELEVATED);
    }
    Ok(handle)
}

pub fn shape(window: u64, shape: Shape) -> Result<()> {
    let handle = ours(window)?;
    let command = match shape {
        Shape::Minimized => SW_MINIMIZE,
        Shape::Maximized => SW_MAXIMIZE,
        Shape::Normal => SW_RESTORE,
        Shape::Full => bail!("Windows has no full screen state another program can set: press the application's own key for it, often f11"),
    };
    // SAFETY: a live window; the result is the previous visibility, so the
    // state is read back instead.
    let (small, large) = unsafe {
        let _ = ShowWindow(handle, command);
        (IsIconic(handle).as_bool(), IsZoomed(handle).as_bool())
    };
    let done = match shape {
        Shape::Minimized => small,
        Shape::Maximized => large,
        _ => !small,
    };
    if !done {
        bail!("the window did not change shape");
    }
    Ok(())
}

pub fn place(window: u64, rect: Rect) -> Result<()> {
    if rect.w <= 0 || rect.h <= 0 {
        bail!("a window cannot be {}x{}", rect.w, rect.h);
    }
    let handle = ours(window)?;
    // SAFETY: a live window.
    unsafe {
        // A minimized or maximized window keeps its own place.
        if IsIconic(handle).as_bool() || IsZoomed(handle).as_bool() {
            let _ = ShowWindow(handle, SW_RESTORE);
        }
        SetWindowPos(
            handle,
            None,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
    }
    Ok(())
}

/// What the close button sends.
pub fn close(window: u64) -> Result<()> {
    let handle = ours(window)?;
    // SAFETY: a system command message carries only its code.
    unsafe {
        PostMessageW(
            Some(handle),
            WM_SYSCOMMAND,
            WPARAM(SC_CLOSE as usize),
            LPARAM(0),
        )
    }?;
    Ok(())
}

/// The window a click at this point would reach; `None` over the desktop or the
/// taskbar.
pub fn over(x: i32, y: i32) -> Option<u64> {
    // SAFETY: any point and handle are accepted.
    let window = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
    if window.is_invalid() {
        return None;
    }
    let class = system::class(window);
    (!matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd"))
        .then(|| system::number(window))
}

unsafe extern "system" fn collect(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    into: LPARAM,
) -> BOOL {
    // SAFETY: `into` is the vector `screens` passed, alive for the enumeration.
    let out = unsafe { &mut *(into.0 as *mut Vec<HMONITOR>) };
    out.push(monitor);
    BOOL(1)
}

/// The monitors, the primary one first. Units are physical pixels, so one
/// pixel to each.
pub fn screens() -> Result<Vec<Screen>> {
    let mut monitors: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback runs only during this call, while the vector is borrowed.
    let listed = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut monitors as *mut _ as isize),
        )
    };
    if !listed.as_bool() {
        bail!("Windows would not list the monitors");
    }
    let mut out = Vec::new();
    for monitor in monitors {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: the size tells Windows the extended structure is there.
        let read = unsafe {
            GetMonitorInfoW(
                monitor,
                (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>(),
            )
        };
        if !read.as_bool() {
            continue;
        }
        let r = info.monitorInfo.rcMonitor;
        let end = info.szDevice.iter().position(|&c| c == 0);
        let name = &info.szDevice[..end.unwrap_or(info.szDevice.len())];
        let screen = Screen {
            name: String::from_utf16_lossy(name),
            rect: Rect {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            },
            scale: 100,
        };
        if info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0 {
            out.insert(0, screen);
        } else {
            out.push(screen);
        }
    }
    Ok(out)
}
