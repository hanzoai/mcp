//! Capture with BitBlt from the screen into a top-down DIB.

use super::rules;
use crate::{Rect, Shot};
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
