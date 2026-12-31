//! Capture with BitBlt from the screen into a top-down DIB.

use super::rules;
use crate::{Rect, Shot};
use ::windows::core::BOOL;
use ::windows::Win32::Foundation::{HWND, LPARAM};
use ::windows::Win32::Graphics::Dwm::DwmFlush;
use ::windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowDisplayAffinity, GetWindowThreadProcessId, IsWindowVisible,
    SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WINDOW_DISPLAY_AFFINITY,
};
use ::windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use ::windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
use anyhow::{bail, Result};
use std::ffi::c_void;

/// A bound on the bitmap, far above any real desktop.
const PIXELS: usize = 1 << 27;

struct Screen(HDC);
impl Drop for Screen {
    fn drop(&mut self) {
        // SAFETY: the DC came from GetDC(None).
        unsafe { ReleaseDC(None, self.0) };
    }
}

struct Memory {
    dc: HDC,
    previous: HGDIOBJ,
}
impl Drop for Memory {
    fn drop(&mut self) {
        // Nothing to do if releasing fails.
        // SAFETY: our own DC, with its original bitmap selected back first.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteDC(self.dc);
        }
    }
}

struct Bitmap(HBITMAP);
impl Drop for Bitmap {
    fn drop(&mut self) {
        // Nothing to do if deleting fails.
        // SAFETY: our own bitmap, no longer selected into a DC.
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

/// This process's windows while they are left out of a capture, each with what
/// it was set to before. Nothing changes on the person's screen.
struct Hidden(Vec<(HWND, u32)>);

unsafe extern "system" fn ours(window: HWND, found: LPARAM) -> BOOL {
    let mut pid = 0;
    // SAFETY: a window being enumerated, and the vector `hidden` passed, which
    // outlives the enumeration.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == std::process::id() && IsWindowVisible(window).as_bool() {
            let mut was = 0;
            if GetWindowDisplayAffinity(window, &mut was).is_ok() && was != WDA_EXCLUDEFROMCAPTURE.0 {
                (*(found.0 as *mut Vec<(HWND, u32)>)).push((window, was));
            }
        }
    }
    true.into()
}

fn hidden() -> Hidden {
    let mut found: Vec<(HWND, u32)> = Vec::new();
    // SAFETY: the callback only uses the vector during this call.
    let _ = unsafe { EnumWindows(Some(ours), LPARAM(&mut found as *mut _ as isize)) };
    // SAFETY: windows of this process. One that refuses stays in the picture.
    found.retain(|(window, _)| unsafe { SetWindowDisplayAffinity(*window, WDA_EXCLUDEFROMCAPTURE) }.is_ok());
    if !found.is_empty() {
        // The compositor takes it in with its next frame.
        // SAFETY: no arguments; an error leaves the windows in this picture.
        let _ = unsafe { DwmFlush() };
    }
    Hidden(found)
}

impl Drop for Hidden {
    fn drop(&mut self) {
        for (window, was) in &self.0 {
            // SAFETY: a window of this process; one that has closed refuses.
            let _ = unsafe { SetWindowDisplayAffinity(*window, WINDOW_DISPLAY_AFFINITY(*was)) };
        }
    }
}

/// What `shot(None)` covers: the primary monitor, in pixels.
pub fn size() -> (i32, i32) {
    // SAFETY: GetSystemMetrics only reads.
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// The primary monitor when `rect` is `None`.
pub fn shot(rect: Option<Rect>) -> Result<Shot> {
    let rect = rect.unwrap_or_else(|| {
        let (w, h) = size();
        Rect { x: 0, y: 0, w, h }
    });
    let (w, h) = (
        usize::try_from(rect.w).unwrap_or(0),
        usize::try_from(rect.h).unwrap_or(0),
    );
    if w == 0 || h == 0 || w.saturating_mul(h) > PIXELS {
        bail!("cannot capture a {}x{} rectangle", rect.w, rect.h);
    }
    let _hidden = hidden();
    // SAFETY: GDI calls on objects owned by the guards above; the pixel slice
    // covers exactly the w*h*4 bytes of the DIB and is copied before it is freed.
    // Guards drop in reverse order: the memory DC releases the bitmap first.
    unsafe {
        let screen = Screen(GetDC(None));
        if screen.0.is_invalid() {
            bail!("no screen device context");
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: rect.w,
                biHeight: -rect.h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = Bitmap(CreateDIBSection(
            Some(screen.0),
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )?);
        let dc = CreateCompatibleDC(Some(screen.0));
        if dc.is_invalid() {
            bail!("could not create a memory device context");
        }
        let memory = Memory {
            dc,
            previous: SelectObject(dc, bitmap.0.into()),
        };
        if bits.is_null() {
            bail!("could not create a capture bitmap");
        }
        BitBlt(
            memory.dc,
            0,
            0,
            rect.w,
            rect.h,
            Some(screen.0),
            rect.x,
            rect.y,
            SRCCOPY | CAPTUREBLT,
        )?;
        let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), w * h * 4).to_vec();
        Ok(Shot {
            w: w as u32,
            h: h as u32,
            rgba: rules::rgba(pixels),
        })
    }
}
