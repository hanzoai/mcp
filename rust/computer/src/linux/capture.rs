//! Pixels and where they changed: MIT-SHM for the one, DAMAGE for the other, on
//! a connection of their own whose only events are damage.

use crate::{Rect, Shot};
use anyhow::{anyhow, bail, Context, Result};
use std::os::fd::{AsFd, AsRawFd};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::damage::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

/// Memory shared with the server, which writes pictures into it.
struct Segment {
    id: u32,
    at: *mut libc::c_void,
    length: usize,
}

impl Drop for Segment {
    fn drop(&mut self) {
        // SAFETY: the mapping made in `segment`, unmapped once.
        unsafe { libc::munmap(self.at, self.length) };
    }
}

pub(super) struct Capture {
    x: RustConnection,
    root: u32,
    /// The server can hand out shared memory (MIT-SHM 1.2); a remote one cannot.
    shared: bool,
    segment: Option<Segment>,
    damage: Option<u32>,
}

// SAFETY: the segment is this value's alone, and `&mut self` keeps it on one
// thread at a time.
unsafe impl Send for Capture {}

impl Capture {
    pub fn open() -> Result<Capture> {
        let (x, screen) = x11rb::connect(None).context("cannot reach the X display")?;
        let root = x.setup().roots[screen].root;
        let version = match x.extension_information(shm::X11_EXTENSION_NAME)? {
            Some(_) => Some(x.shm_query_version()?.reply()?),
            None => None,
        };
        let shared = version.is_some_and(|v| (v.major_version, v.minor_version) >= (1, 2));
        Ok(Capture {
            x,
            root,
            shared,
            segment: None,
            damage: None,
        })
    }

    /// Shared memory of at least `length` bytes.
    fn segment(&mut self, length: usize) -> Result<(u32, *const u8)> {
        if self.segment.as_ref().is_none_or(|s| s.length < length) {
            if let Some(old) = self.segment.take() {
                self.x.shm_detach(old.id)?;
            }
            let id = self.x.generate_id()?;
            let size = u32::try_from(length)?;
            let made = self.x.shm_create_segment(id, size, false)?.reply()?;
            // SAFETY: a new read-only mapping of the server's file of this length.
            let at = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    length,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    made.shm_fd.as_raw_fd(),
                    0,
                )
            };
            if at == libc::MAP_FAILED {
                bail!(
                    "cannot map the picture: {}",
                    std::io::Error::last_os_error()
                );
            }
            self.segment = Some(Segment { id, at, length });
        }
        let segment = self.segment.as_ref().ok_or_else(|| anyhow!("no segment"))?;
        Ok((segment.id, segment.at.cast()))
    }

    /// The pixels of `area`, which lies on the screen.
    pub fn shot(&mut self, area: Rect) -> Result<Shot> {
        let (x, y) = (area.x as i16, area.y as i16);
        let (w, h) = (area.w as u16, area.h as u16);
        let length = usize::from(w) * usize::from(h) * 4;
        let mut rgba = if self.shared {
            let (id, at) = self.segment(length)?;
            let format = ImageFormat::Z_PIXMAP.into();
            let got = self
                .x
                .shm_get_image(self.root, x, y, w, h, !0, format, id, 0)?
                .reply()?;
            if got.size as usize != length {
                bail!("the display is not 32 bits per pixel");
            }
            // SAFETY: the reply says the server has written these bytes, and it
            // writes no more until the next request.
            unsafe { std::slice::from_raw_parts(at, length) }.to_vec()
        } else {
            let format = ImageFormat::Z_PIXMAP;
            self.x
                .get_image(format, self.root, x, y, w, h, !0)?
                .reply()?
                .data
        };
        if rgba.len() != length {
            bail!("the display is not 32 bits per pixel");
        }
        for p in rgba.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        Ok(Shot {
            w: w.into(),
            h: h.into(),
            rgba,
        })
    }

    /// Sleeps until something is drawn, at most `within`; the areas drawn.
    pub fn damage(&mut self, within: Duration) -> Result<Vec<Rect>> {
        let damage = match self.damage {
            Some(damage) => damage,
            None => {
                self.x.damage_query_version(1, 1)?.reply()?;
                let id = self.x.generate_id()?;
                let level = damage::ReportLevel::DELTA_RECTANGLES;
                self.x.damage_create(id, self.root, level)?.check()?;
                *self.damage.insert(id)
            }
        };
        let end = Instant::now() + within;
        let mut areas = Vec::new();
        loop {
            while let Some(event) = self.x.poll_for_event()? {
                if let Event::DamageNotify(drawn) = event {
                    let a = drawn.area;
                    areas.push(Rect {
                        x: a.x.into(),
                        y: a.y.into(),
                        w: a.width.into(),
                        h: a.height.into(),
                    });
                }
            }
            let left = end.saturating_duration_since(Instant::now());
            if !areas.is_empty() || left.is_zero() {
                break;
            }
            let mut fd = libc::pollfd {
                fd: self.x.stream().as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = i32::try_from(left.as_millis()).unwrap_or(i32::MAX).max(1);
            // SAFETY: one descriptor, live for the call.
            unsafe { libc::poll(&mut fd, 1, ms) };
        }
        if !areas.is_empty() {
            // Emptied before the pixels are read: what is drawn from now on is
            // said again.
            self.x.damage_subtract(damage, x11rb::NONE, x11rb::NONE)?;
            self.x.flush()?;
        }
        Ok(areas)
    }
}
