//! The last picture of a screen, and which tiles of it changed when.
//!
//! Each change has a number. Every tile keeps the number that last changed it,
//! so what a holder of any earlier number lacks is the join of the tiles above
//! it, in memory that does not grow with the watchers or how far behind they are.

use crate::{Rect, Shot};
use anyhow::Result;
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, ResizeOptions, Resizer};
use jpeg_encoder::{ColorType, Encoder};

/// The side of a tile in pixels: a multiple of a JPEG block, so changed areas
/// meet without seams.
const TILE: usize = 32;
/// JPEG quality.
const QUALITY: u8 = 70;

pub struct Canvas {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
    /// The number that last changed each tile, row by row.
    tiles: Vec<u64>,
    /// A holder of a number below this has another picture.
    born: u64,
    at: u64,
}

impl Canvas {
    /// An empty picture whose numbers start above `born`.
    pub fn new(w: u32, h: u32, born: u64) -> Canvas {
        let (w, h) = (w as usize, h as usize);
        Canvas {
            w,
            h,
            rgba: vec![0; w * h * 4],
            tiles: vec![0; w.div_ceil(TILE) * h.div_ceil(TILE)],
            born,
            at: born,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.w as u32, self.h as u32)
    }

    /// The number of the newest change.
    pub fn at(&self) -> u64 {
        self.at
    }

    /// Takes the pixels `shot` has of `area`, which lies on the screen. True when
    /// any of them differ from those held.
    pub fn paint(&mut self, area: Rect, shot: &Shot) -> bool {
        let (x, y) = (area.x.max(0) as usize, area.y.max(0) as usize);
        let (w, h) = (shot.w as usize, shot.h as usize);
        let (right, bottom) = ((x + w).min(self.w), (y + h).min(self.h));
        let across = self.w.div_ceil(TILE);
        let next = self.at + 1;
        let mut changed = false;
        for row in y / TILE..bottom.div_ceil(TILE) {
            for column in x / TILE..right.div_ceil(TILE) {
                let (left, width) = (x.max(column * TILE), right.min((column + 1) * TILE));
                let mut differs = false;
                for line in y.max(row * TILE)..bottom.min((row + 1) * TILE) {
                    let from = ((line - y) * w + left - x) * 4;
                    let new = &shot.rgba[from..from + (width - left) * 4];
                    let to = (line * self.w + left) * 4;
                    let held = &mut self.rgba[to..to + new.len()];
                    if held != new {
                        held.copy_from_slice(new);
                        differs = true;
                    }
                }
                if differs {
                    self.tiles[row * across + column] = next;
                    changed = true;
                }
            }
        }
        if changed {
            self.at = next;
        }
        changed
    }

    /// What a holder of number `have` lacks: the whole picture when it holds
    /// none of this one, nothing when it is up to date, else the joined areas
    /// changed since.
    pub fn since(&self, have: u64) -> Vec<Rect> {
        if self.at == self.born {
            return Vec::new();
        }
        if have <= self.born || have > self.at {
            return vec![Rect {
                x: 0,
                y: 0,
                w: self.w as i32,
                h: self.h as i32,
            }];
        }
        let mut out: Vec<Rect> = Vec::new();
        let across = self.w.div_ceil(TILE);
        for (row, tiles) in self.tiles.chunks(across.max(1)).enumerate() {
            let mut column = 0;
            while column < tiles.len() {
                if tiles[column] <= have {
                    column += 1;
                    continue;
                }
                let start = column;
                while column < tiles.len() && tiles[column] > have {
                    column += 1;
                }
                let x = (start * TILE) as i32;
                let w = (column * TILE).min(self.w) as i32 - x;
                let y = (row * TILE) as i32;
                let h = ((row + 1) * TILE).min(self.h) as i32 - y;
                // A run under one of the same width joins it.
                match out
                    .iter_mut()
                    .find(|r| r.x == x && r.w == w && r.y + r.h == y)
                {
                    Some(above) => above.h += h,
                    None => out.push(Rect { x, y, w, h }),
                }
            }
        }
        out
    }

    /// The size of the picture whose long edge is at most `edge`.
    pub fn scaled(&self, edge: u32) -> (u32, u32) {
        let (w, h) = self.size();
        let long = w.max(h);
        if long <= edge {
            return (w, h);
        }
        let part = |side: u32| (u64::from(side) * u64::from(edge) / u64::from(long)).max(1) as u32;
        (part(w), part(h))
    }

    /// `area` as a JPEG of the picture whose long edge is at most `edge`, with
    /// the rectangle of that picture it fills.
    pub fn pack(&self, area: Rect, edge: u32) -> Result<(Rect, Vec<u8>)> {
        let (width, height) = self.scaled(edge);
        let (rect, pixels) = if (width, height) == self.size() {
            let (x, y, w) = (area.x as usize, area.y as usize, area.w as usize);
            let mut pixels = Vec::with_capacity(w * area.h as usize * 4);
            for line in y..y + area.h as usize {
                let from = (line * self.w + x) * 4;
                pixels.extend_from_slice(&self.rgba[from..from + w * 4]);
            }
            (area, pixels)
        } else {
            // Two pixels more on each side: the filter reaches past the change.
            let span = |from: i32, length: i32, to: u32, whole: usize| {
                let (to, whole) = (i64::from(to), whole as i64);
                let start = (i64::from(from) * to / whole - 2).max(0);
                let end = ((i64::from(from + length) * to + whole - 1) / whole + 2).min(to);
                (start as i32, (end - start) as i32)
            };
            let (x, w) = span(area.x, area.w, width, self.w);
            let (y, h) = span(area.y, area.h, height, self.h);
            let (sx, sy) = (
                self.w as f64 / f64::from(width),
                self.h as f64 / f64::from(height),
            );
            let from = ImageRef::new(self.w as u32, self.h as u32, &self.rgba, PixelType::U8x4)?;
            let mut to = Image::new(w as u32, h as u32, PixelType::U8x4);
            let (left, top) = (f64::from(x) * sx, f64::from(y) * sy);
            // Never past the edge by a rounding.
            let cut = ResizeOptions::new().use_alpha(false).crop(
                left,
                top,
                (f64::from(w) * sx).min(self.w as f64 - left),
                (f64::from(h) * sy).min(self.h as f64 - top),
            );
            Resizer::new().resize(&from, &mut to, &cut)?;
            (Rect { x, y, w, h }, to.into_vec())
        };
        let mut out = Vec::new();
        Encoder::new(&mut out, QUALITY).encode(
            &pixels,
            u16::try_from(rect.w)?,
            u16::try_from(rect.h)?,
            ColorType::Rgba,
        )?;
        Ok((rect, out))
    }
}
