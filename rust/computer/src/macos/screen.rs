//! Capture through ScreenCaptureKit (macOS 14 and later): a stream to each
//! display, and pictures cut from its newest frame.

use super::app;
use super::stream::{Picture, Stream};
use crate::{Rect, Screen, Shot};
use anyhow::{anyhow, bail, Result};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGRect};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGDirectDisplayID,
    CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayIsBuiltin, CGDisplayMode, CGError,
    CGGetActiveDisplayList, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGMainDisplayID,
    CGPreflightScreenCaptureAccess,
};
use objc2_foundation::NSError;
use objc2_screen_capture_kit::SCShareableContent;
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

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
    Ok(identified()?
        .into_iter()
        .map(|(_, screen)| screen)
        .collect())
}

fn identified() -> Result<Vec<(CGDirectDisplayID, Screen)>> {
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
        .map(|(n, &d)| {
            (
                d,
                Screen {
                    name: if CGDisplayIsBuiltin(d) {
                        "built-in".to_string()
                    } else {
                        format!("display {}", n + 1)
                    },
                    rect: rect_of(CGDisplayBounds(d)),
                    scale: scale(d),
                },
            )
        })
        .collect())
}

/// A canvas of RGBA pixels, `scale` hundredths of a pixel to the point.
struct Canvas {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
}

/// The open streams, one to a display, each as it was when it was opened.
#[derive(Default)]
pub struct Capture {
    streams: HashMap<CGDirectDisplayID, (Screen, Stream)>,
    /// When input was last sent, which the next picture should show.
    pub acted: Option<Instant>,
    /// When the frame last told as damage arrived.
    told: Option<Instant>,
}

impl Capture {
    /// Streams for the displays `rect` touches, opened or replaced as needed.
    fn open(&mut self, rect: Rect) -> Result<Vec<(CGDirectDisplayID, Screen)>> {
        let touched: Vec<_> = identified()?
            .into_iter()
            .filter(|(_, screen)| intersect(rect, screen.rect).is_some())
            .collect();
        if touched.is_empty() {
            bail!("the rectangle is on no display");
        }
        let stale = |(id, screen): &&(CGDirectDisplayID, Screen)| {
            self.streams
                .get(id)
                // A stream opened before this process had a window shows them.
                .is_none_or(|(was, stream)| {
                    was != screen || !stream.alive() || (!stream.hides && app::shown())
                })
        };
        let needed: Vec<_> = touched.iter().filter(stale).cloned().collect();
        if needed.is_empty() {
            return Ok(touched);
        }
        if !CGPreflightScreenCaptureAccess() {
            bail!("Screen Recording permission is missing: System Settings > Privacy & Security > Screen & System Audio Recording");
        }
        let content = content()?;
        // SAFETY: reading properties of the live content object.
        let displays = unsafe { content.displays() };
        // SAFETY: as above.
        let apps = unsafe { content.applications() };
        let own = apps
            .iter()
            // SAFETY: as above.
            .find(|a| unsafe { a.processID() } as u32 == std::process::id());
        for (id, screen) in needed {
            let display = displays
                .iter()
                // SAFETY: as above.
                .find(|d| unsafe { d.displayID() } == id)
                .ok_or_else(|| anyhow!("the display cannot be captured"))?;
            let pixels = |points: i32| points.max(0) as usize * screen.scale as usize / 100;
            let (w, h) = (pixels(screen.rect.w), pixels(screen.rect.h));
            let stream = Stream::new(&display, own.as_deref(), w, h)?;
            self.streams.insert(id, (screen, stream));
        }
        Ok(touched)
    }

    /// Sleeps until the main display has a new frame, at most `within`. The
    /// whole of it is given, and the reader compares.
    pub fn damage(&mut self, within: Duration) -> Result<Vec<Rect>> {
        let main = CGMainDisplayID();
        let rect = rect_of(CGDisplayBounds(main));
        self.open(rect)?;
        let Some((_, stream)) = self.streams.get(&main) else {
            bail!("the display cannot be captured");
        };
        Ok(match stream.newer(self.told, within) {
            Some(at) => {
                self.told = Some(at);
                vec![rect]
            }
            None => Vec::new(),
        })
    }

    /// Copy what every display shows of `rect` into one canvas.
    fn draw(&mut self, rect: Rect, scale: u32) -> Result<Canvas> {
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
        for (id, screen) in self.open(rect)? {
            let (Some(part), Some((_, stream))) =
                (intersect(rect, screen.rect), self.streams.get(&id))
            else {
                continue;
            };
            let pixels = |points: i32| points.max(0) as usize * screen.scale as usize / 100;
            let offset = scaled(part.y - rect.y) * w * 4 + scaled(part.x - rect.x) * 4;
            let picture = Picture {
                rgba: &mut canvas.rgba[offset..],
                stride: w * 4,
                w: scaled(part.w).min(w - scaled(part.x - rect.x)),
                h: scaled(part.h).min(h - scaled(part.y - rect.y)),
            };
            let from = (
                pixels(part.x - screen.rect.x),
                pixels(part.y - screen.rect.y),
            );
            let step = f64::from(screen.scale) / f64::from(scale);
            stream.copy(self.acted, from, step, picture)?;
        }
        Ok(canvas)
    }

    /// The main display when `rect` is `None`, one pixel to the point.
    pub fn shot(&mut self, rect: Option<Rect>) -> Result<Shot> {
        // Also connects this process to the window server, which capture requires.
        let main = CGMainDisplayID();
        let rect = rect.unwrap_or_else(|| rect_of(CGDisplayBounds(main)));
        let canvas = self.draw(rect, 100)?;
        Ok(Shot {
            w: canvas.w as u32,
            h: canvas.h as u32,
            rgba: canvas.rgba,
        })
    }

    /// The same part of the screen at the pixels of the finest display it
    /// touches, for reading, with the rectangle it covers.
    pub fn image(&mut self, rect: Option<Rect>) -> Result<(Rect, CFRetained<CGImage>)> {
        let main = CGMainDisplayID();
        let rect = rect.unwrap_or_else(|| rect_of(CGDisplayBounds(main)));
        let finest = displays()?
            .iter()
            .filter(|s| intersect(rect, s.rect).is_some())
            .map(|s| s.scale)
            .max()
            .unwrap_or(100);
        let mut canvas = self.draw(rect, finest)?;
        // The image copies the pixels, so it outlives the canvas.
        let image = CGBitmapContextCreateImage(Some(&*context(&mut canvas)?))
            .ok_or_else(|| anyhow!("no image of the capture"))?;
        Ok((rect, image))
    }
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
