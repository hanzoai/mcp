//! Fast tile-grid `FrameDelta` detector and real-time `ActionVerifier`.
//!
//! Operates strictly in RAM on packed RGB8 / RGBA8 / Luma8 frames from
//! [`crate::screen_stream::ScreenStreamRingBuffer`] with zero filesystem I/O:
//! - [`FrameDeltaDetector`]: divides frames into a `16×9` or `28×28` patch grid,
//!   computes fast mean-L1 tile diffs against the prior frame, emits
//!   `dirty_ratio`, `dirty_tiles`, and merged normalized `[0..1000]`
//!   `changed_rects` so Autopilot can skip redundant VLM encodes
//!   (`dirty_ratio == 0.0`) and route dirty regions straight to `DeltaViT`.
//! - [`ActionVerifier`]: compares pre-action and post-action frames around a
//!   normalized `(x, y)` target + radius, measuring both local ROI (`roi_l1`)
//!   and global (`global_l1`) visual deltas in `< 500 µs` on 720p/1080p frames
//!   to break desktop/OSWorld click loops immediately when an action had no effect.

mod verifier;
#[cfg(test)]
mod tests;

pub use verifier::{
    ActionOutcome, ActionTarget, ActionVerification, ActionVerifier, ActionVerifierConfig,
};

use serde::{Deserialize, Serialize};

use crate::screen_stream::{PixelFormat, ScreenFrame, ScreenStreamError};

/// Normalized screen bounding rectangle in `[0..1000]` coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NormRect {
    pub x0: u16,
    pub y0: u16,
    pub x1: u16,
    pub y1: u16,
}

impl NormRect {
    /// Full screen rectangle `[0, 0, 1000, 1000]`.
    pub const FULL: Self = Self {
        x0: 0,
        y0: 0,
        x1: 1000,
        y1: 1000,
    };

    /// Constructs a normalized rectangle clamped to `0..=1000` with `x0 <= x1`, `y0 <= y1`.
    #[inline]
    pub fn new(x0: u16, y0: u16, x1: u16, y1: u16) -> Self {
        let x0 = x0.min(1000);
        let y0 = y0.min(1000);
        let x1 = x1.min(1000).max(x0);
        let y1 = y1.min(1000).max(y0);
        Self { x0, y0, x1, y1 }
    }

    #[inline]
    pub const fn width(self) -> u16 {
        self.x1.saturating_sub(self.x0)
    }

    #[inline]
    pub const fn height(self) -> u16 {
        self.y1.saturating_sub(self.y0)
    }

    #[inline]
    pub const fn area(self) -> u32 {
        (self.width() as u32) * (self.height() as u32)
    }

    #[inline]
    pub const fn contains(self, x: u16, y: u16) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }

    #[inline]
    pub const fn intersects_or_touches(self, other: Self) -> bool {
        self.x0 <= other.x1 && other.x0 <= self.x1 && self.y0 <= other.y1 && other.y0 <= self.y1
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// Converts `[0..1000]` coordinates into pixel bounds `(x0, y0, x1, y1)` clamped
    /// to `(frame_w, frame_h)` with at least 1×1 extent when frame dimensions are non-zero.
    #[inline]
    pub fn to_pixel_bounds(self, frame_w: u32, frame_h: u32) -> (usize, usize, usize, usize) {
        if frame_w == 0 || frame_h == 0 {
            return (0, 0, 0, 0);
        }
        let w = frame_w as usize;
        let h = frame_h as usize;
        let mut x0 = ((self.x0 as usize) * w) / 1000;
        let mut y0 = ((self.y0 as usize) * h) / 1000;
        let mut x1 = ((self.x1 as usize) * w).div_ceil(1000).min(w);
        let mut y1 = ((self.y1 as usize) * h).div_ceil(1000).min(h);
        if x0 >= w {
            x0 = w - 1;
        }
        if y0 >= h {
            y0 = h - 1;
        }
        if x1 <= x0 {
            x1 = (x0 + 1).min(w);
        }
        if y1 <= y0 {
            y1 = (y0 + 1).min(h);
        }
        (x0, y0, x1, y1)
    }
}

/// Patch-grid geometry for [`FrameDeltaDetector`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TileGrid {
    pub cols: u16,
    pub rows: u16,
}

impl TileGrid {
    /// 16×9 widescreen patch grid (144 tiles; 80×80 px/tile at 1280×720).
    pub const GRID_16X9: Self = Self { cols: 16, rows: 9 };
    /// 28×28 ViT patch grid (784 tiles; direct alignment with DeltaViT tokens).
    pub const GRID_28X28: Self = Self { cols: 28, rows: 28 };

    #[inline]
    pub const fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols: if cols == 0 { 1 } else { cols },
            rows: if rows == 0 { 1 } else { rows },
        }
    }

    #[inline]
    pub const fn total_tiles(self) -> usize {
        (self.cols as usize) * (self.rows as usize)
    }

    /// Converts a tile-grid box `[min_tx..=max_tx, min_ty..=max_ty]` to `[0..1000]`.
    #[inline]
    pub fn tile_box_to_norm_rect(
        self,
        min_tx: u16,
        min_ty: u16,
        max_tx: u16,
        max_ty: u16,
    ) -> NormRect {
        let cols = u32::from(self.cols.max(1));
        let rows = u32::from(self.rows.max(1));
        let x0 = ((u32::from(min_tx) * 1000) / cols).min(1000) as u16;
        let y0 = ((u32::from(min_ty) * 1000) / rows).min(1000) as u16;
        let x1 = (((u32::from(max_tx) + 1) * 1000) / cols).min(1000) as u16;
        let y1 = (((u32::from(max_ty) + 1) * 1000) / rows).min(1000) as u16;
        NormRect::new(x0, y0, x1, y1)
    }
}

impl Default for TileGrid {
    fn default() -> Self {
        Self::GRID_16X9
    }
}

/// Configuration for [`FrameDeltaDetector`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameDeltaConfig {
    pub grid: TileGrid,
    /// Per-tile mean-L1 threshold in `[0.0, 1.0]` above which a tile is marked dirty.
    pub tile_l1_threshold: f32,
    /// Tile gap tolerance when merging neighboring dirty tiles into `changed_rects`.
    pub merge_gap_tiles: u16,
    /// Maximum number of merged normalized rects emitted.
    pub max_changed_rects: usize,
}

impl Default for FrameDeltaConfig {
    fn default() -> Self {
        Self {
            grid: TileGrid::GRID_16X9,
            tile_l1_threshold: 0.012,
            merge_gap_tiles: 0,
            max_changed_rects: 8,
        }
    }
}

impl FrameDeltaConfig {
    pub fn grid_16x9() -> Self {
        Self::default()
    }

    pub fn grid_28x28() -> Self {
        Self {
            grid: TileGrid::GRID_28X28,
            ..Self::default()
        }
    }

    fn normalized(mut self) -> Self {
        self.grid = TileGrid::new(self.grid.cols, self.grid.rows);
        self.tile_l1_threshold = self.tile_l1_threshold.clamp(0.0, 1.0);
        self.max_changed_rects = self.max_changed_rects.max(1);
        self
    }
}

/// Output of a tile-grid frame diff for VLM skip gating and `DeltaViT` routing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameDelta {
    pub grid: TileGrid,
    /// Fraction of tiles marked dirty in `[0.0, 1.0]`. `0.0` skips redundant VLM encodes.
    pub dirty_ratio: f32,
    /// Row-major indices (`ty * cols + tx`) of dirty tiles, sorted ascending.
    pub dirty_tiles: Vec<u32>,
    /// Merged `[0..1000]` normalized bounding boxes covering all dirty tiles.
    pub changed_rects: Vec<NormRect>,
    /// Frame-wide mean L1 estimate in `[0.0, 1.0]`.
    pub mean_l1: f32,
    /// Maximum tile mean L1 in `[0.0, 1.0]`.
    pub max_tile_l1: f32,
}

impl FrameDelta {
    /// Zero-delta result indicating an identical frame (skip VLM encode).
    pub fn unchanged(grid: TileGrid) -> Self {
        Self {
            grid,
            dirty_ratio: 0.0,
            dirty_tiles: Vec::new(),
            changed_rects: Vec::new(),
            mean_l1: 0.0,
            max_tile_l1: 0.0,
        }
    }

    /// Full-frame dirty result (e.g. initial keyframe or dimension/format change).
    pub fn full(grid: TileGrid) -> Self {
        let total = grid.total_tiles();
        Self {
            grid,
            dirty_ratio: 1.0,
            dirty_tiles: (0..total as u32).collect(),
            changed_rects: vec![NormRect::FULL],
            mean_l1: 1.0,
            max_tile_l1: 1.0,
        }
    }

    /// True when no tiles changed (`dirty_ratio == 0.0`) so VLM encoding can be skipped.
    #[inline]
    pub fn should_skip_vlm(&self) -> bool {
        self.dirty_ratio == 0.0 && self.dirty_tiles.is_empty()
    }
}

/// Fast pure-Rust tile-grid frame-delta detector.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameDeltaDetector {
    config: FrameDeltaConfig,
}

impl FrameDeltaDetector {
    pub fn new(config: FrameDeltaConfig) -> Self {
        Self {
            config: config.normalized(),
        }
    }

    pub fn with_grid(grid: TileGrid) -> Self {
        Self::new(FrameDeltaConfig {
            grid,
            ..FrameDeltaConfig::default()
        })
    }

    #[inline]
    pub fn config(&self) -> FrameDeltaConfig {
        self.config
    }

    /// Computes tile-grid delta between two retained [`ScreenFrame`]s.
    ///
    /// Dimension or pixel-format changes return [`FrameDelta::full`].
    pub fn detect_frames(
        &self,
        prev: &ScreenFrame,
        curr: &ScreenFrame,
    ) -> Result<FrameDelta, ScreenStreamError> {
        if prev.width != curr.width || prev.height != curr.height || prev.format != curr.format {
            if curr.width == 0 || curr.height == 0 {
                return Err(ScreenStreamError::ZeroDimensions);
            }
            return Ok(FrameDelta::full(self.config.grid));
        }
        self.detect(
            prev.pixels(),
            curr.pixels(),
            curr.width,
            curr.height,
            curr.format,
        )
    }

    /// Computes tile-grid delta directly on raw packed pixel buffers.
    pub fn detect(
        &self,
        prev: &[u8],
        curr: &[u8],
        width: u32,
        height: u32,
        format: PixelFormat,
    ) -> Result<FrameDelta, ScreenStreamError> {
        validate_pair(prev, curr, width, height, format)?;
        let grid = self.config.grid;
        if prev == curr {
            return Ok(FrameDelta::unchanged(grid));
        }

        let w = width as usize;
        let h = height as usize;
        let bpp = format.bytes_per_pixel();
        let channels = active_channels(format);
        let row_bytes = w * bpp;
        let cols = usize::from(grid.cols);
        let rows = usize::from(grid.rows);
        let target_y = if rows >= 20 { 4usize } else { 8usize };
        let target_x = if cols >= 20 { 6usize } else { 8usize };

        let mut tile_x_bounds = Vec::with_capacity(cols);
        for tx in 0..cols {
            let x0 = (tx * w) / cols;
            let x1 = ((tx + 1) * w) / cols;
            let tw = x1.saturating_sub(x0);
            let x_step = (tw / target_x).max(1);
            let x_samples = if tw == 0 { 0 } else { tw.div_ceil(x_step) };
            tile_x_bounds.push((x0 * bpp, x1 * bpp, x_step, x_samples));
        }

        let mut dirty_tiles = Vec::new();
        let mut dirty_mask = vec![false; cols * rows];
        let mut tile_sums = vec![0u64; cols];
        let mut l1_sum = 0.0f64;
        let mut active_tiles = 0usize;
        let mut max_tile_l1 = 0.0f32;
        let threshold = self.config.tile_l1_threshold;
        let ch_scale = (channels as f64) * 255.0;

        // Single sequential top-to-bottom pass over sampled rows (L1-cache friendly).
        for ty in 0..rows {
            let y0 = (ty * h) / rows;
            let y1 = ((ty + 1) * h) / rows;
            if y0 >= y1 {
                continue;
            }
            let th = y1 - y0;
            let y_step = (th / target_y).max(1);
            let y_samples = th.div_ceil(y_step);
            tile_sums.fill(0);

            let mut y = y0;
            while y < y1 {
                let base = y * row_bytes;
                let ra = &prev[base..base + row_bytes];
                let rb = &curr[base..base + row_bytes];
                if ra != rb {
                    for (tx, &(bx0, bx1, x_step, _)) in tile_x_bounds.iter().enumerate() {
                        if bx0 >= bx1 {
                            continue;
                        }
                        let pa = &ra[bx0..bx1];
                        let pb = &rb[bx0..bx1];
                        if pa != pb {
                            tile_sums[tx] += sample_tile_row_l1(pa, pb, bpp, x_step, format);
                        }
                    }
                }
                y += y_step;
            }

            let row_offset = ty * cols;
            for (tx, &(_, _, _, x_samples)) in tile_x_bounds.iter().enumerate() {
                if x_samples == 0 {
                    continue;
                }
                active_tiles += 1;
                let sum = tile_sums[tx];
                if sum == 0 {
                    continue;
                }
                let denom = (y_samples * x_samples) as f64 * ch_scale;
                let tile_l1 = (sum as f64 / denom).clamp(0.0, 1.0) as f32;
                l1_sum += f64::from(tile_l1);
                if tile_l1 > max_tile_l1 {
                    max_tile_l1 = tile_l1;
                }
                if tile_l1 >= threshold {
                    let idx = row_offset + tx;
                    dirty_mask[idx] = true;
                    dirty_tiles.push(idx as u32);
                }
            }
        }

        let mean_l1 = if active_tiles > 0 {
            (l1_sum / active_tiles as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        if dirty_tiles.is_empty() {
            return Ok(FrameDelta {
                grid,
                dirty_ratio: 0.0,
                dirty_tiles,
                changed_rects: Vec::new(),
                mean_l1,
                max_tile_l1,
            });
        }

        let dirty_ratio = (dirty_tiles.len() as f32 / active_tiles.max(1) as f32).clamp(0.0, 1.0);
        let changed_rects = merge_dirty_tiles(
            &dirty_mask,
            grid,
            self.config.merge_gap_tiles,
            self.config.max_changed_rects,
        );

        Ok(FrameDelta {
            grid,
            dirty_ratio,
            dirty_tiles,
            changed_rects,
            mean_l1,
            max_tile_l1,
        })
    }
}

/// Convenience one-shot tile-grid frame diff.
pub fn compute_frame_delta(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
    config: FrameDeltaConfig,
) -> Result<FrameDelta, ScreenStreamError> {
    FrameDeltaDetector::new(config).detect(prev, curr, width, height, format)
}

#[inline]
pub(crate) fn validate_pair(
    a: &[u8],
    b: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
) -> Result<(), ScreenStreamError> {
    if width == 0 || height == 0 {
        return Err(ScreenStreamError::ZeroDimensions);
    }
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(format.bytes_per_pixel());
    if a.len() != expected {
        return Err(ScreenStreamError::BufferLengthMismatch {
            expected,
            actual: a.len(),
        });
    }
    if b.len() != expected {
        return Err(ScreenStreamError::BufferLengthMismatch {
            expected,
            actual: b.len(),
        });
    }
    Ok(())
}

#[inline]
pub(crate) fn active_channels(format: PixelFormat) -> usize {
    match format {
        PixelFormat::Rgba8 | PixelFormat::Rgb8 => 3,
        PixelFormat::Luma8 => 1,
    }
}

#[inline]
pub(crate) fn pixel_l1(a: &[u8], b: &[u8], off: usize, format: PixelFormat) -> u32 {
    match format {
        PixelFormat::Rgba8 | PixelFormat::Rgb8 => {
            a[off].abs_diff(b[off]) as u32
                + a[off + 1].abs_diff(b[off + 1]) as u32
                + a[off + 2].abs_diff(b[off + 2]) as u32
        }
        PixelFormat::Luma8 => a[off].abs_diff(b[off]) as u32,
    }
}

#[inline]
fn sample_tile_row_l1(
    pa: &[u8],
    pb: &[u8],
    bpp: usize,
    x_step: usize,
    format: PixelFormat,
) -> u64 {
    let step_bytes = x_step * bpp;
    let len = pa.len();
    let mut sum = 0u64;
    let mut off = 0usize;
    match format {
        PixelFormat::Rgba8 | PixelFormat::Rgb8 => {
            while off + 2 < len {
                sum += pa[off].abs_diff(pb[off]) as u64
                    + pa[off + 1].abs_diff(pb[off + 1]) as u64
                    + pa[off + 2].abs_diff(pb[off + 2]) as u64;
                off += step_bytes;
            }
        }
        PixelFormat::Luma8 => {
            while off < len {
                sum += pa[off].abs_diff(pb[off]) as u64;
                off += step_bytes;
            }
        }
    }
    if sum == 0 && x_step > 1 {
        // Fallback when a sub-stride detail differed inside this row slice.
        let mut exact = 0u64;
        let mut p = 0usize;
        while p + bpp <= len {
            exact += u64::from(pixel_l1(pa, pb, p, format));
            p += bpp;
        }
        sum = exact.div_ceil(x_step as u64);
    }
    sum
}

fn merge_dirty_tiles(
    dirty_mask: &[bool],
    grid: TileGrid,
    gap: u16,
    max_rects: usize,
) -> Vec<NormRect> {
    let cols = usize::from(grid.cols);
    let rows = usize::from(grid.rows);
    let mut visited = vec![false; cols * rows];
    let mut queue = Vec::new();
    let mut rects = Vec::new();
    let reach = (gap as isize).saturating_add(1);

    for start_ty in 0..rows {
        for start_tx in 0..cols {
            let start_idx = start_ty * cols + start_tx;
            if !dirty_mask[start_idx] || visited[start_idx] {
                continue;
            }
            visited[start_idx] = true;
            queue.clear();
            queue.push((start_tx, start_ty));
            let (mut min_tx, mut max_tx) = (start_tx, start_tx);
            let (mut min_ty, mut max_ty) = (start_ty, start_ty);

            while let Some((cx, cy)) = queue.pop() {
                min_tx = min_tx.min(cx);
                max_tx = max_tx.max(cx);
                min_ty = min_ty.min(cy);
                max_ty = max_ty.max(cy);

                let ny0 = (cy as isize - reach).max(0) as usize;
                let ny1 = (cy as isize + reach).min(rows as isize - 1) as usize;
                let nx0 = (cx as isize - reach).max(0) as usize;
                let nx1 = (cx as isize + reach).min(cols as isize - 1) as usize;

                for ny in ny0..=ny1 {
                    for nx in nx0..=nx1 {
                        let nidx = ny * cols + nx;
                        if dirty_mask[nidx] && !visited[nidx] {
                            visited[nidx] = true;
                            queue.push((nx, ny));
                        }
                    }
                }
            }

            rects.push(grid.tile_box_to_norm_rect(
                min_tx as u16,
                min_ty as u16,
                max_tx as u16,
                max_ty as u16,
            ));
        }
    }

    let mut merged = true;
    while merged {
        merged = false;
        'outer: for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                if rects[i].intersects_or_touches(rects[j]) {
                    rects[i] = rects[i].union(rects[j]);
                    rects.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }

    while rects.len() > max_rects {
        let mut best = (0usize, 1usize, u32::MAX);
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let u = rects[i].union(rects[j]);
                let waste = u
                    .area()
                    .saturating_sub(rects[i].area())
                    .saturating_sub(rects[j].area());
                if waste < best.2 {
                    best = (i, j, waste);
                }
            }
        }
        rects[best.0] = rects[best.0].union(rects[best.1]);
        rects.swap_remove(best.1);
    }

    rects.sort_by(|a, b| {
        b.area()
            .cmp(&a.area())
            .then_with(|| a.y0.cmp(&b.y0))
            .then_with(|| a.x0.cmp(&b.x0))
    });
    rects
}
