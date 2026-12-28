//! Capture through ScreenCaptureKit (macOS 14 and later), one image per display
//! under the rectangle, drawn into one RGBA canvas at one pixel per point.

use crate::{Rect, Screen, Shot};
use anyhow::{anyhow, bail, Result};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGDirectDisplayID,
    CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayIsBuiltin, CGDisplayMode, CGError,
    CGGetActiveDisplayList, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGMainDisplayID,
    CGPreflightScreenCaptureAccess,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);
/// A bound on the canvas, far above any real desktop.
const PIXELS: usize = 1 << 27;

/// An object handed from a completion queue to the caller.
struct Passed<T>(T);
// SAFETY: the wrapped objects are immutable results with atomic reference counts,
// and only the receiving thread touches them after the send.
unsafe impl<T> Send for Passed<T> {}

fn failure(error: *mut NSError) -> String {
    // SAFETY: null or a live error for the duration of the completion block.
    match unsafe { error.as_ref() } {
        Some(e) => e.localizedDescription().to_string(),
        None => "no result".to_string(),
    }
}

fn content() -> Result<Retained<SCShareableContent>> {
    let (send, receive) = mpsc::channel();
    let done = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: null or a live object, retained here before the block returns.
            let result = unsafe { Retained::retain(content) }
                .map(Passed)
                .ok_or_else(|| failure(error));
            // The receiver may have timed out.
            let _ = send.send(result);
        },
    );
    // SAFETY: the block matches the handler's signature.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&done) };
    receive
        .recv_timeout(WAIT)
        .map_err(|_| anyhow!("ScreenCaptureKit did not answer"))?
        .map(|p| p.0)
        .map_err(|e| anyhow!("could not list displays: {e}"))
}

fn capture(
    display: &SCDisplay,
    part: Rect,
    origin: CGPoint,
    size: (usize, usize),
) -> Result<CFRetained<CGImage>> {
    // SAFETY: a live display and an empty exclusion list.
    let filter = unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            &NSArray::new(),
        )
    };
    // SAFETY: a fresh configuration with in-range values; the source rectangle
    // is in the display's own coordinates.
    let config = unsafe {
        let config = SCStreamConfiguration::new();
        config.setWidth(size.0);
        config.setHeight(size.1);
        config.setShowsCursor(false);
        config.setSourceRect(CGRect {
            origin: CGPoint {
                x: f64::from(part.x) - origin.x,
                y: f64::from(part.y) - origin.y,
            },
            size: CGSize {
                width: part.w.into(),
                height: part.h.into(),
            },
        });
        config
    };
    let (send, receive) = mpsc::channel();
    let done = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        // SAFETY: null or a live image, retained here before the block returns.
        let result = NonNull::new(image)
            .map(|i| Passed(unsafe { CFRetained::retain(i) }))
            .ok_or_else(|| failure(error));
        // The receiver may have timed out.
        let _ = send.send(result);
    });
    // SAFETY: live filter and configuration, and a block of the handler's signature.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&done),
        )
    };
    receive
        .recv_timeout(WAIT)
        .map_err(|_| anyhow!("ScreenCaptureKit did not answer"))?
        .map(|p| p.0)
        .map_err(|e| anyhow!("capture failed: {e}"))
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let w = (a.x + a.w).min(b.x + b.w) - x;
    let h = (a.y + a.h).min(b.y + b.h) - y;
    (w > 0 && h > 0).then_some(Rect { x, y, w, h })
}

fn rect_of(r: CGRect) -> Rect {
    Rect {
        x: r.origin.x.round() as i32,
        y: r.origin.y.round() as i32,
        w: r.size.width.round() as i32,
        h: r.size.height.round() as i32,
    }
}

/// What `shot(None)` covers: the main display, in points.
pub fn size() -> (i32, i32) {
    let r = rect_of(CGDisplayBounds(CGMainDisplayID()));
    (r.w, r.h)
}

/// Physical pixels per point of a display, in hundredths.
fn scale(display: CGDirectDisplayID) -> u32 {
    let points = CGDisplayBounds(display).size.width;
    let pixels = CGDisplayMode::pixel_width(CGDisplayCopyDisplayMode(display).as_deref());
    if points <= 0.0 || pixels == 0 {
        return 100;
    }
    (pixels as f64 / points * 100.0).round() as u32
}

/// The active displays, the main one first.
pub fn displays() -> Result<Vec<Screen>> {
    let main = CGMainDisplayID();
    let mut ids = [0 as CGDirectDisplayID; 16];
    let mut count = 0;
    // SAFETY: `ids` holds the sixteen entries asked for and `count` is writable.
    let error = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
    if error != CGError::Success {
        bail!("could not list the displays");
    }
    let mut ids = ids[..count as usize].to_vec();
    ids.sort_by_key(|&d| (d != main, d));
    Ok(ids
        .iter()
        .enumerate()
        .map(|(n, &d)| Screen {
            name: if CGDisplayIsBuiltin(d) {
                "built-in".to_string()
            } else {
                format!("display {}", n + 1)
            },
            rect: rect_of(CGDisplayBounds(d)),
            scale: scale(d),
        })
        .collect())
}

/// A canvas of RGBA pixels, `scale` hundredths of a pixel to the point.
struct Canvas {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
}

/// Draw what every display shows of `rect` into one canvas.
fn draw(rect: Rect, scale: u32) -> Result<Canvas> {
    if !CGPreflightScreenCaptureAccess() {
        bail!("Screen Recording permission is missing: System Settings > Privacy & Security > Screen & System Audio Recording");
    }
    let scaled =
        |points: i32| usize::try_from(i64::from(points) * i64::from(scale) / 100).unwrap_or(0);
    let (w, h) = (scaled(rect.w), scaled(rect.h));
    if w == 0 || h == 0 || w.saturating_mul(h) > PIXELS {
        bail!("cannot capture a {}x{} rectangle", rect.w, rect.h);
    }
    let mut canvas = Canvas {
        w,
        h,
        rgba: vec![0u8; w * h * 4],
    };
    let context = context(&mut canvas)?;
    let content = content()?;
    let mut covered = false;
    // SAFETY: reading properties of the live content object.
    for display in unsafe { content.displays() }.iter() {
        // SAFETY: as above.
        let frame = unsafe { display.frame() };
        let Some(part) = intersect(rect, rect_of(frame)) else {
            continue;
        };
        let size = (scaled(part.w), scaled(part.h));
        let image = capture(&display, part, frame.origin, size)?;
        // The context's origin is bottom left.
        let target = CGRect {
            origin: CGPoint {
                x: scaled(part.x - rect.x) as f64,
                y: scaled(rect.y + rect.h - part.y - part.h) as f64,
            },
            size: CGSize {
                width: size.0 as f64,
                height: size.1 as f64,
            },
        };
        CGContext::draw_image(Some(&context), target, Some(&image));
        covered = true;
    }
    drop(context);
    if !covered {
        bail!("the rectangle is on no display");
    }
    Ok(canvas)
}

/// A bitmap context that draws into the canvas, which must outlive it.
fn context(canvas: &mut Canvas) -> Result<CFRetained<CGContext>> {
    let space = CGColorSpace::new_device_rgb().ok_or_else(|| anyhow!("no colour space"))?;
    let layout = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    // SAFETY: the buffer holds h rows of w*4 bytes; every caller drops the
    // context before it moves or drops the canvas.
    unsafe {
        CGBitmapContextCreate(
            canvas.rgba.as_mut_ptr().cast(),
            canvas.w,
            canvas.h,
            8,
            canvas.w * 4,
            Some(&space),
            layout,
        )
    }
    .ok_or_else(|| anyhow!("no bitmap context"))
}

/// The main display when `rect` is `None`, one pixel to the point.
pub fn shot(rect: Option<Rect>) -> Result<Shot> {
    // Also connects this process to the window server, which capture requires.
    let main = CGMainDisplayID();
    let rect = rect.unwrap_or_else(|| rect_of(CGDisplayBounds(main)));
    let canvas = draw(rect, 100)?;
    Ok(Shot {
        w: canvas.w as u32,
        h: canvas.h as u32,
        rgba: canvas.rgba,
    })
}

/// The same part of the screen at the pixels of the display it starts on, for
/// reading, with the rectangle it covers.
pub fn image(rect: Option<Rect>) -> Result<(Rect, CFRetained<CGImage>)> {
    let main = CGMainDisplayID();
    let rect = rect.unwrap_or_else(|| rect_of(CGDisplayBounds(main)));
    let finest = displays()?
        .iter()
        .filter(|s| intersect(rect, s.rect).is_some())
        .map(|s| s.scale)
        .max()
        .unwrap_or(100);
    let mut canvas = draw(rect, finest)?;
    // The image copies the pixels, so it outlives the canvas.
    let image = CGBitmapContextCreateImage(Some(&*context(&mut canvas)?))
        .ok_or_else(|| anyhow!("no image of the capture"))?;
    Ok((rect, image))
}
