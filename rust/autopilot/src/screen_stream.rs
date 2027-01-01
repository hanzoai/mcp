//! RAM-only live screen-diff ring buffer for Skydive-grade real-time streaming.
//!
//! Design invariants:
//! - Strictly in-memory: never performs filesystem I/O.
//! - Zero retention on drop or clear: all pixel buffers are explicitly wiped to
//!   zero with a compiler fence so screen contents do not linger in freed RAM.
//! - Zero heap churn after warmup: ring slots reuse their backing `Vec<u8>`
//!   allocations via `clear()` + `extend_from_slice()`, and burst emissions
//!   return stack-allocated [`FrameBurst`] handles without heap allocation.
//! - Fast `O(W*H)` L1 pixel delta with 8-byte word-skipping + 64-bit dHash.

use crate::frame_delta::{
    ActionTarget, ActionVerification, ActionVerifier, FrameDelta, FrameDeltaConfig,
    FrameDeltaDetector,
};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{compiler_fence, Ordering};

/// Maximum number of frames emitted together in a [`StreamDecision::VideoBurst`].
pub const MAX_BURST_FRAMES: usize = 4;

/// Supported packed pixel layouts for downsampled screen captures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelFormat {
    /// 4 bytes per pixel: `[R, G, B, A]`. Alpha is ignored in L1 RGB delta.
    Rgba8,
    /// 3 bytes per pixel: `[R, G, B]`.
    Rgb8,
    /// 1 byte per pixel: `[Y]`.
    Luma8,
}

impl PixelFormat {
    /// Number of bytes occupied by a single pixel.
    #[inline]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            PixelFormat::Rgba8 => 4,
            PixelFormat::Rgb8 => 3,
            PixelFormat::Luma8 => 1,
        }
    }

    /// Number of color/luma channels counted in normalized L1 delta.
    #[inline]
    const fn active_channels(self) -> usize {
        match self {
            PixelFormat::Rgba8 | PixelFormat::Rgb8 => 3,
            PixelFormat::Luma8 => 1,
        }
    }
}

/// Configuration for [`ScreenStreamRingBuffer`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenStreamConfig {
    /// Number of ring buffer slots retained in RAM (clamped to `>= 2`).
    pub capacity: usize,
    /// Normalized L1 pixel delta threshold in `[0.0, 1.0]` below which a frame
    /// is skipped as unchanged.
    pub delta_threshold: f32,
    /// Minimum frames included when entering video burst mode (clamped `2..=4`).
    pub burst_min_frames: usize,
    /// Maximum frames included in a video burst (clamped `burst_min_frames..=4`).
    pub burst_max_frames: usize,
    /// Consecutive changed frames required within `burst_window_ms` to trigger
    /// `VideoBurst` emission.
    pub sustained_motion_frames: usize,
    /// Maximum inter-frame gap (in milliseconds) that still counts as sustained
    /// animation/loading/scrolling rather than isolated discrete transitions.
    pub burst_window_ms: u64,
}

impl Default for ScreenStreamConfig {
    fn default() -> Self {
        Self {
            capacity: 8,
            delta_threshold: 0.015,
            burst_min_frames: 2,
            burst_max_frames: MAX_BURST_FRAMES,
            sustained_motion_frames: 2,
            burst_window_ms: 750,
        }
    }
}

impl ScreenStreamConfig {
    fn normalized(mut self) -> Self {
        self.capacity = self.capacity.max(2);
        self.delta_threshold = self.delta_threshold.clamp(0.0, 1.0);
        self.burst_min_frames = self.burst_min_frames.clamp(2, MAX_BURST_FRAMES);
        self.burst_max_frames = self
            .burst_max_frames
            .clamp(self.burst_min_frames, MAX_BURST_FRAMES);
        self.sustained_motion_frames = self.sustained_motion_frames.max(2);
        self
    }
}

/// Errors produced when validating an incoming frame buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenStreamError {
    ZeroDimensions,
    BufferLengthMismatch { expected: usize, actual: usize },
}

impl fmt::Display for ScreenStreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScreenStreamError::ZeroDimensions => {
                f.write_str("frame width and height must be non-zero")
            }
            ScreenStreamError::BufferLengthMismatch { expected, actual } => {
                write!(f, "pixel buffer length mismatch: expected {expected}, got {actual}")
            }
        }
    }
}

impl std::error::Error for ScreenStreamError {}

/// Difference metrics between a newly captured frame and the previous retained frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameDiffMetrics {
    /// Normalized L1 pixel delta in `[0.0, 1.0]`.
    pub l1_delta: f32,
    /// 64-bit perceptual difference hash (dHash) of the incoming frame.
    pub dhash: u64,
    /// Hamming distance (`0..=64`) between the previous and incoming dHash.
    pub dhash_hamming: u32,
    /// True when frame dimensions or pixel format changed from the previous frame.
    pub dimensions_changed: bool,
}

/// One downsampled frame stored strictly in RAM.
///
/// Zeroizes its pixel buffer on [`Drop`] so screen pixels never linger in freed
/// heap memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenFrame {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub dhash: u64,
    pixels: Vec<u8>,
}

impl ScreenFrame {
    fn empty_with_capacity(cap: usize) -> Self {
        Self {
            seq: 0,
            timestamp_ms: 0,
            width: 0,
            height: 0,
            format: PixelFormat::Rgba8,
            dhash: 0,
            pixels: Vec::with_capacity(cap),
        }
    }

    /// Read-only view of the raw packed pixels.
    #[inline]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Current pixel payload size in bytes.
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    /// Allocated backing buffer capacity in bytes.
    #[inline]
    pub fn backing_capacity(&self) -> usize {
        self.pixels.capacity()
    }

    /// Explicitly zeroes all bytes in the pixel buffer and clears metadata.
    pub fn zeroize(&mut self) {
        self.pixels.fill(0);
        compiler_fence(Ordering::SeqCst);
        self.pixels.clear();
        self.seq = 0;
        self.timestamp_ms = 0;
        self.width = 0;
        self.height = 0;
        self.dhash = 0;
    }

    fn overwrite_from(
        &mut self,
        seq: u64,
        timestamp_ms: u64,
        width: u32,
        height: u32,
        format: PixelFormat,
        dhash: u64,
        pixels: &[u8],
    ) {
        self.seq = seq;
        self.timestamp_ms = timestamp_ms;
        self.width = width;
        self.height = height;
        self.format = format;
        self.dhash = dhash;
        self.pixels.clear();
        self.pixels.extend_from_slice(pixels);
    }
}

impl Drop for ScreenFrame {
    fn drop(&mut self) {
        if !self.pixels.is_empty() {
            self.pixels.fill(0);
            compiler_fence(Ordering::SeqCst);
        }
    }
}

/// Zero-allocation stack-backed slice of 2–4 frames for [`StreamDecision::VideoBurst`],
/// ordered oldest to newest.
#[derive(Clone, Copy, Debug)]
pub struct FrameBurst<'a> {
    frames: [Option<&'a ScreenFrame>; MAX_BURST_FRAMES],
    len: usize,
}

impl<'a> FrameBurst<'a> {
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn get(&self, idx: usize) -> Option<&'a ScreenFrame> {
        if idx < self.len {
            self.frames[idx]
        } else {
            None
        }
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = &'a ScreenFrame> + '_ {
        self.frames[..self.len].iter().flatten().copied()
    }

    /// Clones the referenced frames for sending across thread boundaries.
    pub fn to_owned_frames(&self) -> Vec<ScreenFrame> {
        self.iter().cloned().collect()
    }
}

/// Adaptive emission decision returned by [`ScreenStreamRingBuffer::push_frame`].
#[derive(Debug)]
pub enum StreamDecision<'a> {
    /// Frame delta is below threshold: nothing sent to the vision model.
    SkipUnchanged { metrics: FrameDiffMetrics },
    /// Discrete UI transition (or initial keyframe): emit a single frame.
    SingleFrame {
        frame: &'a ScreenFrame,
        metrics: FrameDiffMetrics,
    },
    /// Sustained animation, loading, or scrolling: emit 2–4 consecutive frames.
    VideoBurst {
        frames: FrameBurst<'a>,
        metrics: FrameDiffMetrics,
    },
}

impl<'a> StreamDecision<'a> {
    #[inline]
    pub fn is_skip(&self) -> bool {
        matches!(self, StreamDecision::SkipUnchanged { .. })
    }

    #[inline]
    pub fn is_single(&self) -> bool {
        matches!(self, StreamDecision::SingleFrame { .. })
    }

    #[inline]
    pub fn is_burst(&self) -> bool {
        matches!(self, StreamDecision::VideoBurst { .. })
    }

    #[inline]
    pub fn metrics(&self) -> FrameDiffMetrics {
        match self {
            StreamDecision::SkipUnchanged { metrics }
            | StreamDecision::SingleFrame { metrics, .. }
            | StreamDecision::VideoBurst { metrics, .. } => *metrics,
        }
    }
}

/// Cumulative runtime telemetry for a [`ScreenStreamRingBuffer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamStats {
    pub frames_ingested: u64,
    pub frames_skipped: u64,
    pub single_emissions: u64,
    pub burst_emissions: u64,
    pub peak_ram_bytes: usize,
}

/// RAM-only circular buffer of recent downsampled screen frames with adaptive
/// skip / single-frame / video-burst emission.
pub struct ScreenStreamRingBuffer {
    config: ScreenStreamConfig,
    slots: Vec<ScreenFrame>,
    /// Index where the next retained frame will be written.
    write_idx: usize,
    /// Number of valid frames currently stored (`<= config.capacity`).
    len: usize,
    /// Monotonic sequence number for retained frames.
    next_seq: u64,
    /// Count of consecutive changed frames within `burst_window_ms`.
    motion_streak: usize,
    /// Timestamp of the last changed frame.
    last_change_ms: u64,
    stats: StreamStats,
}

impl ScreenStreamRingBuffer {
    /// Creates a new ring buffer with the given configuration.
    pub fn new(config: ScreenStreamConfig) -> Self {
        Self::with_preallocated_frame_bytes(config, 0)
    }

    /// Creates a new ring buffer with every slot pre-sized to `expected_frame_bytes`,
    /// guaranteeing zero heap allocations even during the initial warmup window.
    pub fn with_preallocated_frame_bytes(
        config: ScreenStreamConfig,
        expected_frame_bytes: usize,
    ) -> Self {
        let config = config.normalized();
        let mut slots = Vec::with_capacity(config.capacity);
        for _ in 0..config.capacity {
            slots.push(ScreenFrame::empty_with_capacity(expected_frame_bytes));
        }
        Self {
            config,
            slots,
            write_idx: 0,
            len: 0,
            next_seq: 1,
            motion_streak: 0,
            last_change_ms: 0,
            stats: StreamStats::default(),
        }
    }

    #[inline]
    pub fn config(&self) -> ScreenStreamConfig {
        self.config
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.config.capacity
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn stats(&self) -> StreamStats {
        self.stats
    }

    /// Total heap bytes currently allocated across all ring slots.
    pub fn ram_bytes(&self) -> usize {
        self.slots.iter().map(ScreenFrame::backing_capacity).sum()
    }

    /// Returns the most recently retained frame, if any.
    pub fn latest(&self) -> Option<&ScreenFrame> {
        if self.len == 0 {
            return None;
        }
        let idx = (self.write_idx + self.config.capacity - 1) % self.config.capacity;
        Some(&self.slots[idx])
    }

    /// Returns the retained frame immediately preceding [`Self::latest`], if any.
    pub fn previous(&self) -> Option<&ScreenFrame> {
        if self.len < 2 {
            return None;
        }
        let idx = (self.write_idx + self.config.capacity - 2) % self.config.capacity;
        Some(&self.slots[idx])
    }

    /// Computes tile-grid [`FrameDelta`] between the last two retained frames in RAM.
    pub fn latest_frame_delta(&self, config: FrameDeltaConfig) -> Option<FrameDelta> {
        let curr = self.latest()?;
        match self.previous() {
            Some(prev) => FrameDeltaDetector::new(config).detect_frames(prev, curr).ok(),
            None => Some(FrameDelta::full(config.grid)),
        }
    }

    /// Verifies a UI action comparing `previous` vs `latest` frames strictly in RAM.
    pub fn verify_last_action(
        &self,
        target: ActionTarget,
        verifier: &ActionVerifier,
    ) -> Option<ActionVerification> {
        verifier.verify_frames(self.previous()?, self.latest()?, target).ok()
    }

    /// Ingests a frame and returns both the [`StreamDecision`] and tile-grid [`FrameDelta`].
    pub fn push_frame_with_delta(
        &mut self,
        width: u32,
        height: u32,
        format: PixelFormat,
        pixels: &[u8],
        timestamp_ms: u64,
        delta_config: FrameDeltaConfig,
    ) -> Result<(StreamDecision<'_>, FrameDelta), ScreenStreamError> {
        validate_buffer(width, height, format, pixels)?;
        let delta = match self.latest() {
            Some(prev)
                if prev.width == width && prev.height == height && prev.format == format =>
            {
                FrameDeltaDetector::new(delta_config)
                    .detect(prev.pixels(), pixels, width, height, format)?
            }
            _ => FrameDelta::full(delta_config.grid),
        };
        let decision = self.push_frame(width, height, format, pixels, timestamp_ms)?;
        Ok((decision, delta))
    }

    /// Convenience wrapper accepting a [`hanzo_computer::Shot`] directly.
    pub fn push_shot(
        &mut self,
        shot: &hanzo_computer::Shot,
        timestamp_ms: u64,
    ) -> Result<StreamDecision<'_>, ScreenStreamError> {
        self.push_frame(shot.w, shot.h, PixelFormat::Rgba8, &shot.rgba, timestamp_ms)
    }

    /// Ingests a downsampled frame, computes its dHash + L1 delta against the
    /// latest retained frame, and returns an adaptive [`StreamDecision`].
    pub fn push_frame(
        &mut self,
        width: u32,
        height: u32,
        format: PixelFormat,
        pixels: &[u8],
        timestamp_ms: u64,
    ) -> Result<StreamDecision<'_>, ScreenStreamError> {
        validate_buffer(width, height, format, pixels)?;
        self.stats.frames_ingested += 1;

        if self.len == 0 {
            let dhash = compute_dhash(pixels, width, height, format);
            let metrics = FrameDiffMetrics {
                l1_delta: 1.0,
                dhash,
                dhash_hamming: 64,
                dimensions_changed: true,
            };
            let idx = self.store_frame(timestamp_ms, width, height, format, dhash, pixels);
            self.motion_streak = 0;
            self.last_change_ms = timestamp_ms;
            self.stats.single_emissions += 1;
            return Ok(StreamDecision::SingleFrame {
                frame: &self.slots[idx],
                metrics,
            });
        }

        let prev_idx = (self.write_idx + self.config.capacity - 1) % self.config.capacity;
        let metrics = {
            let prev = &self.slots[prev_idx];
            if prev.width != width || prev.height != height || prev.format != format {
                let dhash = compute_dhash(pixels, width, height, format);
                FrameDiffMetrics {
                    l1_delta: 1.0,
                    dhash,
                    dhash_hamming: (prev.dhash ^ dhash).count_ones(),
                    dimensions_changed: true,
                }
            } else {
                compute_frame_diff(&prev.pixels, prev.dhash, pixels, width, height, format)
            }
        };

        if !metrics.dimensions_changed && metrics.l1_delta < self.config.delta_threshold {
            self.motion_streak = 0;
            self.stats.frames_skipped += 1;
            return Ok(StreamDecision::SkipUnchanged { metrics });
        }

        let idx = self.store_frame(timestamp_ms, width, height, format, metrics.dhash, pixels);
        let within_window =
            timestamp_ms.saturating_sub(self.last_change_ms) <= self.config.burst_window_ms;
        if self.motion_streak > 0 && within_window {
            self.motion_streak = self.motion_streak.saturating_add(1);
        } else {
            self.motion_streak = 1;
        }
        self.last_change_ms = timestamp_ms;

        if self.motion_streak >= self.config.sustained_motion_frames
            && self.len >= self.config.burst_min_frames
        {
            let count = self
                .motion_streak
                .min(self.config.burst_max_frames)
                .min(self.len);
            self.stats.burst_emissions += 1;
            let burst = self.collect_recent_burst(count);
            Ok(StreamDecision::VideoBurst {
                frames: burst,
                metrics,
            })
        } else {
            self.stats.single_emissions += 1;
            Ok(StreamDecision::SingleFrame {
                frame: &self.slots[idx],
                metrics,
            })
        }
    }

    /// Wipes every pixel buffer in memory and resets the ring state (zero retention).
    pub fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.zeroize();
        }
        compiler_fence(Ordering::SeqCst);
        self.write_idx = 0;
        self.len = 0;
        self.motion_streak = 0;
        self.last_change_ms = 0;
    }

    fn store_frame(
        &mut self,
        timestamp_ms: u64,
        width: u32,
        height: u32,
        format: PixelFormat,
        dhash: u64,
        pixels: &[u8],
    ) -> usize {
        let idx = self.write_idx;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.slots[idx].overwrite_from(seq, timestamp_ms, width, height, format, dhash, pixels);
        self.write_idx = (idx + 1) % self.config.capacity;
        if self.len < self.config.capacity {
            self.len += 1;
        }
        let ram = self.ram_bytes();
        if ram > self.stats.peak_ram_bytes {
            self.stats.peak_ram_bytes = ram;
        }
        idx
    }

    fn collect_recent_burst(&self, count: usize) -> FrameBurst<'_> {
        let count = count.min(MAX_BURST_FRAMES).min(self.len);
        let mut frames = [None; MAX_BURST_FRAMES];
        let cap = self.config.capacity;
        let oldest = (self.write_idx + cap - count) % cap;
        for (i, slot_ref) in frames.iter_mut().enumerate().take(count) {
            let ring_idx = (oldest + i) % cap;
            *slot_ref = Some(&self.slots[ring_idx]);
        }
        FrameBurst { frames, len: count }
    }
}

impl Drop for ScreenStreamRingBuffer {
    fn drop(&mut self) {
        self.clear();
    }
}

#[inline]
fn validate_buffer(
    width: u32,
    height: u32,
    format: PixelFormat,
    pixels: &[u8],
) -> Result<(), ScreenStreamError> {
    if width == 0 || height == 0 {
        return Err(ScreenStreamError::ZeroDimensions);
    }
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(format.bytes_per_pixel());
    if pixels.len() != expected {
        return Err(ScreenStreamError::BufferLengthMismatch {
            expected,
            actual: pixels.len(),
        });
    }
    Ok(())
}

/// Computes a 64-bit perceptual difference hash (dHash) over a 9x8 sampled luma grid.
///
/// Runs in `O(1)` time (72 pixel samples) with zero allocations.
pub fn compute_dhash(pixels: &[u8], width: u32, height: u32, format: PixelFormat) -> u64 {
    if width == 0 || height == 0 {
        return 0;
    }
    let bpp = format.bytes_per_pixel();
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(bpp);
    if pixels.len() < expected {
        return 0;
    }

    let w = width as usize;
    let h = height as usize;
    let mut grid = [0u16; 9 * 8];

    for gy in 0..8usize {
        let y = ((gy * 2 + 1) * h) / 16;
        let row_offset = y.min(h - 1) * w;
        for gx in 0..9usize {
            let x = ((gx * 2 + 1) * w) / 18;
            let base = (row_offset + x.min(w - 1)) * bpp;
            grid[gy * 9 + gx] = sample_luma(pixels, base, format);
        }
    }

    let mut hash = 0u64;
    let mut bit = 0u32;
    for gy in 0..8usize {
        let row = gy * 9;
        for gx in 0..8usize {
            if grid[row + gx] < grid[row + gx + 1] {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

#[inline]
fn sample_luma(pixels: &[u8], base: usize, format: PixelFormat) -> u16 {
    match format {
        PixelFormat::Rgba8 | PixelFormat::Rgb8 => {
            let r = pixels[base] as u32;
            let g = pixels[base + 1] as u32;
            let b = pixels[base + 2] as u32;
            ((77 * r + 150 * g + 29 * b) >> 8) as u16
        }
        PixelFormat::Luma8 => pixels[base] as u16,
    }
}

/// Computes the normalized L1 pixel delta in `[0.0, 1.0]` between two same-sized
/// frames using an `O(W*H)` tight loop with 8-byte word-skipping.
pub fn compute_l1_delta(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
) -> f32 {
    if width == 0 || height == 0 || prev.len() != curr.len() || prev.is_empty() {
        return 1.0;
    }
    let denom = (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(format.active_channels() as u64)
        .saturating_mul(255);
    if denom == 0 {
        return 0.0;
    }

    let sum = match format {
        PixelFormat::Rgba8 => l1_sum_rgba_fast(prev, curr),
        PixelFormat::Rgb8 | PixelFormat::Luma8 => l1_sum_bytes_fast(prev, curr),
    };

    ((sum as f64) / (denom as f64)).clamp(0.0, 1.0) as f32
}

/// Computes both 64-bit dHash (with Hamming distance) and normalized L1 delta
/// in a single zero-allocation call.
pub fn compute_frame_diff(
    prev: &[u8],
    prev_dhash: u64,
    curr: &[u8],
    width: u32,
    height: u32,
    format: PixelFormat,
) -> FrameDiffMetrics {
    let dhash = compute_dhash(curr, width, height, format);
    let l1_delta = compute_l1_delta(prev, curr, width, height, format);
    FrameDiffMetrics {
        l1_delta,
        dhash,
        dhash_hamming: (prev_dhash ^ dhash).count_ones(),
        dimensions_changed: false,
    }
}

#[inline]
fn l1_sum_rgba_fast(prev: &[u8], curr: &[u8]) -> u64 {
    if prev == curr {
        return 0;
    }
    const BLOCK: usize = 256;
    let mut sum = 0u64;
    let prev_blocks = prev.chunks_exact(BLOCK);
    let curr_blocks = curr.chunks_exact(BLOCK);
    let prev_tail = prev_blocks.remainder();
    let curr_tail = curr_blocks.remainder();

    for (ab, bb) in prev_blocks.zip(curr_blocks) {
        if ab == bb {
            continue;
        }
        for (a, b) in ab.chunks_exact(8).zip(bb.chunks_exact(8)) {
            if a != b {
                sum += a[0].abs_diff(b[0]) as u64
                    + a[1].abs_diff(b[1]) as u64
                    + a[2].abs_diff(b[2]) as u64
                    + a[4].abs_diff(b[4]) as u64
                    + a[5].abs_diff(b[5]) as u64
                    + a[6].abs_diff(b[6]) as u64;
            }
        }
    }

    if prev_tail != curr_tail {
        for (a, b) in prev_tail.chunks_exact(4).zip(curr_tail.chunks_exact(4)) {
            sum += a[0].abs_diff(b[0]) as u64
                + a[1].abs_diff(b[1]) as u64
                + a[2].abs_diff(b[2]) as u64;
        }
    }
    sum
}

#[inline]
fn l1_sum_bytes_fast(prev: &[u8], curr: &[u8]) -> u64 {
    if prev == curr {
        return 0;
    }
    const BLOCK: usize = 256;
    let mut sum = 0u64;
    let prev_blocks = prev.chunks_exact(BLOCK);
    let curr_blocks = curr.chunks_exact(BLOCK);
    let prev_tail = prev_blocks.remainder();
    let curr_tail = curr_blocks.remainder();

    for (ab, bb) in prev_blocks.zip(curr_blocks) {
        if ab == bb {
            continue;
        }
        for (a, b) in ab.chunks_exact(8).zip(bb.chunks_exact(8)) {
            if a != b {
                sum += a[0].abs_diff(b[0]) as u64
                    + a[1].abs_diff(b[1]) as u64
                    + a[2].abs_diff(b[2]) as u64
                    + a[3].abs_diff(b[3]) as u64
                    + a[4].abs_diff(b[4]) as u64
                    + a[5].abs_diff(b[5]) as u64
                    + a[6].abs_diff(b[6]) as u64
                    + a[7].abs_diff(b[7]) as u64;
            }
        }
    }

    if prev_tail != curr_tail {
        for (&a, &b) in prev_tail.iter().zip(curr_tail.iter()) {
            sum += a.abs_diff(b) as u64;
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn solid_rgba(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        for px in buf.chunks_exact_mut(4) {
            px.copy_from_slice(&rgba);
        }
        buf
    }

    fn gradient_rgba(w: u32, h: u32, shift: u8) -> Vec<u8> {
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let idx = (y * w as usize + x) * 4;
                buf[idx] = ((x + shift as usize) & 0xFF) as u8;
                buf[idx + 1] = ((y + shift as usize) & 0xFF) as u8;
                buf[idx + 2] = (((x ^ y) + shift as usize) & 0xFF) as u8;
                buf[idx + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn skip_unchanged_and_single_frame_on_discrete_transition() {
        let mut ring = ScreenStreamRingBuffer::new(ScreenStreamConfig::default());
        let f0 = solid_rgba(64, 36, [20, 40, 60, 255]);
        assert!(ring.push_frame(64, 36, PixelFormat::Rgba8, &f0, 100).unwrap().is_single());

        let d1 = ring.push_frame(64, 36, PixelFormat::Rgba8, &f0, 133).unwrap();
        assert!(d1.is_skip());
        assert_eq!(d1.metrics().l1_delta, 0.0);
        assert_eq!(d1.metrics().dhash_hamming, 0);

        let f2 = solid_rgba(64, 36, [200, 180, 160, 255]);
        let d2 = ring.push_frame(64, 36, PixelFormat::Rgba8, &f2, 500).unwrap();
        assert!(d2.is_single());
        assert!(d2.metrics().l1_delta > 0.5);

        assert!(ring.push_frame(64, 36, PixelFormat::Rgba8, &f2, 533).unwrap().is_skip());
        assert_eq!(ring.stats().frames_skipped, 2);
        assert_eq!(ring.stats().single_emissions, 2);
    }

    #[test]
    fn sustained_motion_emits_two_to_four_frame_video_burst() {
        let mut ring = ScreenStreamRingBuffer::new(ScreenStreamConfig {
            capacity: 6,
            delta_threshold: 0.02,
            burst_min_frames: 2,
            burst_max_frames: 4,
            sustained_motion_frames: 2,
            burst_window_ms: 500,
        });

        let base = solid_rgba(64, 36, [10, 10, 10, 255]);
        assert!(ring.push_frame(64, 36, PixelFormat::Rgba8, &base, 0).unwrap().is_single());

        let m1 = solid_rgba(64, 36, [40, 40, 40, 255]);
        assert!(ring.push_frame(64, 36, PixelFormat::Rgba8, &m1, 100).unwrap().is_single());

        let m2 = solid_rgba(64, 36, [80, 80, 80, 255]);
        match ring.push_frame(64, 36, PixelFormat::Rgba8, &m2, 166).unwrap() {
            StreamDecision::VideoBurst { frames, .. } => {
                assert_eq!(frames.len(), 2);
                assert_eq!(frames.get(0).unwrap().timestamp_ms, 100);
                assert_eq!(frames.get(1).unwrap().timestamp_ms, 166);
            }
            other => panic!("expected VideoBurst(2), got {other:?}"),
        }

        for (i, expected_len) in [(3u8, 3usize), (4, 4), (5, 4)] {
            let f = solid_rgba(64, 36, [80 + i * 25, 80 + i * 25, 80 + i * 25, 255]);
            let ts = 166 + (i as u64 - 2) * 50;
            match ring.push_frame(64, 36, PixelFormat::Rgba8, &f, ts).unwrap() {
                StreamDecision::VideoBurst { frames, .. } => assert_eq!(frames.len(), expected_len),
                other => panic!("expected VideoBurst({expected_len}), got {other:?}"),
            }
        }
    }

    #[test]
    fn zero_heap_churn_after_warmup_and_zeroize_on_clear() {
        let (w, h) = (64u32, 36u32);
        let mut ring = ScreenStreamRingBuffer::with_preallocated_frame_bytes(
            ScreenStreamConfig { capacity: 4, ..Default::default() },
            (w * h * 4) as usize,
        );
        let initial_ptrs: Vec<*const u8> = ring.slots.iter().map(|s| s.pixels.as_ptr()).collect();
        let initial_caps: Vec<usize> = ring.slots.iter().map(ScreenFrame::backing_capacity).collect();

        for i in 0..32u8 {
            let frame = solid_rgba(w, h, [i.wrapping_mul(7), i, 128, 255]);
            let _ = ring.push_frame(w, h, PixelFormat::Rgba8, &frame, u64::from(i) * 40).unwrap();
        }

        assert_eq!(initial_ptrs, ring.slots.iter().map(|s| s.pixels.as_ptr()).collect::<Vec<_>>());
        assert_eq!(initial_caps, ring.slots.iter().map(ScreenFrame::backing_capacity).collect::<Vec<_>>());

        ring.clear();
        assert!(ring.is_empty());
        assert!(ring.latest().is_none());
        assert!(ring.slots.iter().all(|s| s.pixels().is_empty() && s.seq == 0));
    }

    #[test]
    fn dhash_detects_structural_change_and_rejects_bad_lengths() {
        let a = gradient_rgba(128, 72, 0);
        let mut b = a.clone();
        for y in 0..72usize {
            let row = &mut b[y * 128 * 4..(y + 1) * 128 * 4];
            for x in 0..64usize {
                for c in 0..4usize {
                    row.swap(x * 4 + c, (127 - x) * 4 + c);
                }
            }
        }
        let ha = compute_dhash(&a, 128, 72, PixelFormat::Rgba8);
        let hb = compute_dhash(&b, 128, 72, PixelFormat::Rgba8);
        assert!((ha ^ hb).count_ones() >= 16);

        let mut ring = ScreenStreamRingBuffer::new(ScreenStreamConfig::default());
        assert_eq!(ring.push_frame(0, 10, PixelFormat::Rgba8, &[], 0).unwrap_err(), ScreenStreamError::ZeroDimensions);
        assert_eq!(
            ring.push_frame(10, 10, PixelFormat::Rgba8, &[0u8; 12], 0).unwrap_err(),
            ScreenStreamError::BufferLengthMismatch { expected: 400, actual: 12 }
        );
    }

    #[test]
    fn microbench_frame_diff_latency_640x360_960x540_1280x720() {
        for &(w, h) in &[(640u32, 360u32), (960, 540), (1280, 720)] {
            let base = gradient_rgba(w, h, 0);
            let mut sparse = base.clone();
            let patch = (sparse.len() / 20) & !3;
            for b in &mut sparse[..patch] {
                *b = b.wrapping_add(48);
            }
            let full = gradient_rgba(w, h, 64);
            let h0 = compute_dhash(&base, w, h, PixelFormat::Rgba8);
            let iters = 20u32;
            let measure = |other: &[u8]| {
                let t = Instant::now();
                let mut sink = 0.0f32;
                for _ in 0..iters {
                    sink += compute_frame_diff(&base, h0, other, w, h, PixelFormat::Rgba8).l1_delta;
                }
                std::hint::black_box(sink);
                t.elapsed().as_secs_f64() * 1e6 / f64::from(iters)
            };
            let unchanged_us = measure(&base);
            let sparse_us = measure(&sparse);
            let full_us = measure(&full);
            eprintln!(
                "[microbench screen_stream] {w}x{h} RGBA8: unchanged={unchanged_us:.1}us, sparse_5%={sparse_us:.1}us, full_100%={full_us:.1}us"
            );
            assert!(unchanged_us.is_finite() && sparse_us.is_finite() && full_us.is_finite());
        }
    }

    #[test]
    fn rgb8_luma8_shot_and_dimension_change_and_window_expiry() {
        let l0 = vec![0u8; 32 * 18];
        let l1 = vec![255u8; 32 * 18];
        assert!((compute_l1_delta(&l0, &l1, 32, 18, PixelFormat::Luma8) - 1.0).abs() < 1e-6);

        let r0 = vec![0u8; 32 * 18 * 3];
        let r1 = vec![128u8; 32 * 18 * 3];
        assert!((compute_l1_delta(&r0, &r1, 32, 18, PixelFormat::Rgb8) - (128.0 / 255.0)).abs() < 1e-3);

        let mut ring = ScreenStreamRingBuffer::new(ScreenStreamConfig {
            capacity: 4,
            burst_window_ms: 200,
            ..Default::default()
        });
        let s0 = hanzo_computer::Shot { w: 32, h: 18, rgba: solid_rgba(32, 18, [0, 0, 0, 255]) };
        let s1 = hanzo_computer::Shot { w: 32, h: 18, rgba: solid_rgba(32, 18, [100, 100, 100, 255]) };
        let s2 = hanzo_computer::Shot { w: 32, h: 18, rgba: solid_rgba(32, 18, [200, 200, 200, 255]) };
        assert!(ring.push_shot(&s0, 0).unwrap().is_single());
        assert!(ring.push_shot(&s1, 100).unwrap().is_single());
        assert!(ring.push_shot(&s2, 600).unwrap().is_single());

        let s3 = solid_rgba(40, 20, [50, 150, 250, 255]);
        assert!(ring.push_frame(40, 20, PixelFormat::Rgba8, &s3, 650).unwrap().metrics().dimensions_changed);
    }
}
