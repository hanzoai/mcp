//! Sub-millisecond UI [`ActionVerifier`] comparing pre-action and post-action
//! frames across both local ROI (`roi_l1`) and global (`global_l1`) regions.

use serde::{Deserialize, Serialize};

use super::{active_channels, pixel_l1, validate_pair, NormRect};
use crate::screen_stream::{PixelFormat, ScreenFrame, ScreenStreamError};

/// Normalized target region `[0..1000]` for a UI action (click, type, scroll).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ActionTarget {
    /// Normalized horizontal center in `0..=1000`.
    pub x: u16,
    /// Normalized vertical center in `0..=1000`.
    pub y: u16,
    /// Normalized ROI half-extent radius in `1..=500`.
    pub radius: u16,
}

impl ActionTarget {
    #[inline]
    pub fn new(x: u16, y: u16, radius: u16) -> Self {
        Self {
            x: x.min(1000),
            y: y.min(1000),
            radius: radius.clamp(1, 500),
        }
    }

    /// Standard click target with a 5% half-width ROI (`10%×10%` box).
    #[inline]
    pub fn click(x: u16, y: u16) -> Self {
        Self::new(x, y, 50)
    }

    /// Text-entry target with a wider 10% half-width ROI for input fields.
    #[inline]
    pub fn type_at(x: u16, y: u16) -> Self {
        Self::new(x, y, 100)
    }

    /// Scroll viewport target with a 15% half-width ROI.
    #[inline]
    pub fn scroll_at(x: u16, y: u16) -> Self {
        Self::new(x, y, 150)
    }

    /// Returns the `[0..1000]` normalized bounding box for this target's ROI.
    #[inline]
    pub fn to_norm_rect(self) -> NormRect {
        let x0 = self.x.saturating_sub(self.radius);
        let y0 = self.y.saturating_sub(self.radius);
        let x1 = self.x.saturating_add(self.radius).min(1000);
        let y1 = self.y.saturating_add(self.radius).min(1000);
        NormRect::new(x0, y0, x1, y1)
    }
}

/// Visual verification verdict after executing a UI action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcome {
    /// Clear visual transition concentrated inside the targeted local ROI.
    ConfirmedLocal,
    /// Clear global UI transition spanning a broad screen region (menu, dialog, nav).
    ConfirmedGlobal,
    /// Negligible visual change locally and globally (missed click / no-op).
    NoVisualChange,
    /// Borderline visual change above noise floor but below clear confirmation.
    Uncertain,
}

impl ActionOutcome {
    #[inline]
    pub const fn is_confirmed(self) -> bool {
        matches!(self, Self::ConfirmedLocal | Self::ConfirmedGlobal)
    }

    #[inline]
    pub const fn is_no_change(self) -> bool {
        matches!(self, Self::NoVisualChange)
    }
}

/// Threshold configuration for [`ActionVerifier`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionVerifierConfig {
    pub local_confirm_l1: f32,
    pub local_confirm_changed_ratio: f32,
    pub global_confirm_l1: f32,
    pub global_outside_changed_ratio: f32,
    pub local_noise_floor_l1: f32,
    pub global_noise_floor_l1: f32,
    pub pixel_noise_threshold: u8,
}

impl Default for ActionVerifierConfig {
    fn default() -> Self {
        Self {
            local_confirm_l1: 0.015,
            local_confirm_changed_ratio: 0.04,
            global_confirm_l1: 0.018,
            global_outside_changed_ratio: 0.10,
            local_noise_floor_l1: 0.003,
            global_noise_floor_l1: 0.003,
            pixel_noise_threshold: 6,
        }
    }
}

/// Verification result returned by [`ActionVerifier::verify`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionVerification {
    pub outcome: ActionOutcome,
    pub roi_l1: f32,
    pub global_l1: f32,
    pub roi_changed_ratio: f32,
    pub roi_rect: NormRect,
}

/// Sub-millisecond pure-Rust UI action verifier (`< 500 µs` on 720p/1080p frames).
#[derive(Clone, Copy, Debug, Default)]
pub struct ActionVerifier {
    config: ActionVerifierConfig,
}

impl ActionVerifier {
    pub fn new(config: ActionVerifierConfig) -> Self {
        Self { config }
    }

    #[inline]
    pub fn config(&self) -> ActionVerifierConfig {
        self.config
    }

    /// Verifies an action between two retained [`ScreenFrame`]s.
    pub fn verify_frames(
        &self,
        pre: &ScreenFrame,
        post: &ScreenFrame,
        target: ActionTarget,
    ) -> Result<ActionVerification, ScreenStreamError> {
        let roi_rect = target.to_norm_rect();
        if pre.width != post.width || pre.height != post.height || pre.format != post.format {
            if post.width == 0 || post.height == 0 {
                return Err(ScreenStreamError::ZeroDimensions);
            }
            return Ok(ActionVerification {
                outcome: ActionOutcome::ConfirmedGlobal,
                roi_l1: 1.0,
                global_l1: 1.0,
                roi_changed_ratio: 1.0,
                roi_rect,
            });
        }
        self.verify(
            pre.pixels(),
            post.pixels(),
            post.width,
            post.height,
            post.format,
            target,
        )
    }

    /// Compares pre-action and post-action frames around `target` and classifies
    /// the outcome (`ConfirmedLocal`, `ConfirmedGlobal`, `NoVisualChange`, `Uncertain`).
    pub fn verify(
        &self,
        pre: &[u8],
        post: &[u8],
        width: u32,
        height: u32,
        format: PixelFormat,
        target: ActionTarget,
    ) -> Result<ActionVerification, ScreenStreamError> {
        validate_pair(pre, post, width, height, format)?;
        let roi_rect = target.to_norm_rect();
        if pre == post {
            return Ok(ActionVerification {
                outcome: ActionOutcome::NoVisualChange,
                roi_l1: 0.0,
                global_l1: 0.0,
                roi_changed_ratio: 0.0,
                roi_rect,
            });
        }

        let w = width as usize;
        let h = height as usize;
        let row_bytes = w * format.bytes_per_pixel();
        let (rx0, ry0, rx1, ry1) = roi_rect.to_pixel_bounds(width, height);
        let noise_px = u32::from(self.config.pixel_noise_threshold);

        let (roi_l1, roi_changed_ratio) =
            measure_roi_change(pre, post, row_bytes, format, rx0, ry0, rx1, ry1, noise_px);
        let (global_l1, outside_roi_l1, outside_changed_ratio) =
            measure_global_change(pre, post, w, h, row_bytes, format, rx0, ry0, rx1, ry1, noise_px);

        let cfg = self.config;
        let local_confirmed = roi_l1 >= cfg.local_confirm_l1
            || (roi_changed_ratio >= cfg.local_confirm_changed_ratio
                && roi_l1 >= cfg.local_noise_floor_l1);
        let broad_global_confirmed = global_l1 >= cfg.global_confirm_l1
            && outside_roi_l1 >= cfg.global_confirm_l1
            && outside_changed_ratio >= cfg.global_outside_changed_ratio;

        let outcome = if broad_global_confirmed {
            ActionOutcome::ConfirmedGlobal
        } else if local_confirmed {
            ActionOutcome::ConfirmedLocal
        } else if global_l1 >= cfg.global_confirm_l1 {
            ActionOutcome::ConfirmedGlobal
        } else if roi_l1 < cfg.local_noise_floor_l1 && global_l1 < cfg.global_noise_floor_l1 {
            ActionOutcome::NoVisualChange
        } else {
            ActionOutcome::Uncertain
        };

        Ok(ActionVerification {
            outcome,
            roi_l1,
            global_l1,
            roi_changed_ratio,
            roi_rect,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_roi_change(
    pre: &[u8],
    post: &[u8],
    row_bytes: usize,
    format: PixelFormat,
    rx0: usize,
    ry0: usize,
    rx1: usize,
    ry1: usize,
    noise_px: u32,
) -> (f32, f32) {
    let bpp = format.bytes_per_pixel();
    let channels = active_channels(format) as u32;
    let roi_w = rx1.saturating_sub(rx0);
    let roi_h = ry1.saturating_sub(ry0);
    if roi_w == 0 || roi_h == 0 {
        return (0.0, 0.0);
    }

    let byte_x0 = rx0 * bpp;
    let byte_x1 = rx1 * bpp;
    let row_step = (roi_h / 24).max(1);
    let col_step = (roi_w / 24).max(1);
    let px_thresh = noise_px * channels;

    let mut dirty_rows = 0usize;
    let mut sampled_rows = 0usize;
    let mut sampled_l1_sum = 0u64;
    let mut sampled_changed_px = 0usize;
    let mut sampled_total_px = 0usize;

    for y in ry0..ry1 {
        let base = y * row_bytes;
        let pa = &pre[base + byte_x0..base + byte_x1];
        let pb = &post[base + byte_x0..base + byte_x1];
        if pa == pb {
            continue;
        }
        dirty_rows += 1;
        if dirty_rows == 1 || roi_h <= 24 || (y - ry0) % row_step == 0 {
            sampled_rows += 1;
            let mut row_l1 = 0u64;
            let mut row_changed = 0usize;
            let mut row_px = 0usize;
            for x in (0..roi_w).step_by(col_step) {
                let d = pixel_l1(pa, pb, x * bpp, format);
                row_l1 += u64::from(d);
                if d >= px_thresh {
                    row_changed += 1;
                }
                row_px += 1;
            }
            if row_l1 == 0 && col_step > 1 {
                row_px = roi_w;
                for x in 0..roi_w {
                    let d = pixel_l1(pa, pb, x * bpp, format);
                    row_l1 += u64::from(d);
                    if d >= px_thresh {
                        row_changed += 1;
                    }
                }
            }
            sampled_l1_sum += row_l1;
            sampled_changed_px += row_changed;
            sampled_total_px += row_px;
        }
    }

    if dirty_rows == 0 || sampled_rows == 0 || sampled_total_px == 0 {
        return (0.0, 0.0);
    }

    let dirty_row_ratio = (dirty_rows as f64) / (roi_h as f64);
    let mean_on_dirty =
        (sampled_l1_sum as f64) / ((sampled_total_px as f64) * f64::from(channels) * 255.0);
    let changed_on_dirty = (sampled_changed_px as f64) / (sampled_total_px as f64);
    (
        (mean_on_dirty * dirty_row_ratio).clamp(0.0, 1.0) as f32,
        (changed_on_dirty * dirty_row_ratio).clamp(0.0, 1.0) as f32,
    )
}

#[allow(clippy::too_many_arguments)]
fn measure_global_change(
    pre: &[u8],
    post: &[u8],
    w: usize,
    h: usize,
    row_bytes: usize,
    format: PixelFormat,
    rx0: usize,
    ry0: usize,
    rx1: usize,
    ry1: usize,
    noise_px: u32,
) -> (f32, f32, f32) {
    let bpp = format.bytes_per_pixel();
    let channels = active_channels(format) as u32;
    let px_thresh = noise_px * channels;
    let row_step = (h / 72).max(1);
    let col_step = (w / 128).max(1);
    let cols_per_row = w.div_ceil(col_step);

    let mut global_l1_sum = 0u64;
    let mut global_samples = 0usize;
    let mut outside_l1_sum = 0u64;
    let mut outside_changed = 0usize;
    let mut outside_samples = 0usize;

    let roi_cols_sampled = if rx0 < rx1 {
        rx1.div_ceil(col_step).saturating_sub(rx0.div_ceil(col_step))
    } else {
        0
    };

    let mut y = 0usize;
    while y < h {
        let in_roi_y = y >= ry0 && y < ry1;
        let row_outside_samples = if in_roi_y {
            cols_per_row.saturating_sub(roi_cols_sampled)
        } else {
            cols_per_row
        };
        global_samples += cols_per_row;
        outside_samples += row_outside_samples;

        let base = y * row_bytes;
        let pa = &pre[base..base + row_bytes];
        let pb = &post[base..base + row_bytes];
        if pa != pb {
            let mut x = 0usize;
            while x < w {
                let off = x * bpp;
                let d = match format {
                    PixelFormat::Rgba8 | PixelFormat::Rgb8 => {
                        pa[off].abs_diff(pb[off]) as u32
                            + pa[off + 1].abs_diff(pb[off + 1]) as u32
                            + pa[off + 2].abs_diff(pb[off + 2]) as u32
                    }
                    PixelFormat::Luma8 => pa[off].abs_diff(pb[off]) as u32,
                };
                global_l1_sum += u64::from(d);
                if !in_roi_y || x < rx0 || x >= rx1 {
                    outside_l1_sum += u64::from(d);
                    if d >= px_thresh {
                        outside_changed += 1;
                    }
                }
                x += col_step;
            }
        }
        y += row_step;
    }

    let denom_ch = f64::from(channels) * 255.0;
    let global_l1 = if global_samples > 0 {
        ((global_l1_sum as f64) / ((global_samples as f64) * denom_ch)).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let outside_l1 = if outside_samples > 0 {
        ((outside_l1_sum as f64) / ((outside_samples as f64) * denom_ch)).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let outside_changed_ratio = if outside_samples > 0 {
        (outside_changed as f64 / outside_samples as f64).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    (global_l1, outside_l1, outside_changed_ratio)
}
