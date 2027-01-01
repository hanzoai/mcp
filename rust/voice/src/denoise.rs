//! Real-time pure-Rust spectral fan-noise suppressor for 16 kHz mono speech.
//!
//! Pipeline per 10 ms hop (`160` samples, 20 ms / `320`-sample sqrt-Hann frames,
//! zero-padded to a `512`-point pure-Rust radix-2 FFT):
//! 1. 75 Hz 2nd-order Butterworth biquad high-pass rumble filter (strips fan/HVAC sub-bass).
//! 2. Minimum-statistics + Gerkmann-Hendriks MMSE-SPP recursive noise-floor PSD tracker
//!    (locks onto stationary broadband and tonal fan hum without eroding speech transients).
//! 3. Ephraim-Malah MMSE-LSA spectral gain with decision-directed a priori SNR (`alpha = 0.96`)
//!    and configurable gain floor (`-18 dB` Balanced, `-24 dB` Aggressive) to eliminate musical noise.
//!
//! Zero heap allocations occur inside [`SpectralDenoiser::process_hop`].

use std::f32::consts::{PI, TAU};

/// Analysis/synthesis frame length: 20 ms at 16 kHz.
pub const DENOISE_FRAME: usize = 320;
/// Hop length (50% overlap): 10 ms at 16 kHz.
pub const DENOISE_HOP: usize = 160;
/// Radix-2 FFT size (zero-padded from 320 samples to prevent circular aliasing).
pub const DENOISE_FFT: usize = 512;
/// Positive frequency bins (`N / 2 + 1`, covering 0 Hz..8 kHz at 31.25 Hz/bin).
pub const DENOISE_BINS: usize = DENOISE_FFT / 2 + 1;
/// Sub-bass rumble high-pass cutoff frequency in Hz.
pub const RUMBLE_HP_HZ: f32 = 75.0;

const MIN_SUB_WINDOWS: usize = 10;
const MIN_SUB_FRAMES: usize = 15; // 10 * 15 * 10 ms = 1.50 s minimum-statistics horizon (> syllable length)
const MIN_STAT_BIAS: f32 = 1.45;
const XI_H1_LINEAR: f32 = 15.85; // +12 dB speech-present prior SNR
const PSD_FLOOR: f32 = 1e-12;

/// Sensitivity preset for real-time spectral noise suppression.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenoiseMode {
    /// Bypass suppression completely (zero algorithmic delay).
    Off,
    /// Balanced fan/HVAC suppression (`alpha = 0.96`, `-18 dB` floor): default for live voice.
    #[default]
    Balanced,
    /// Stronger suppression (`alpha = 0.96`, `-24 dB` floor, `1.35x` over-subtraction) for loud server/DGX rooms.
    Aggressive,
}

/// Tunable DSP parameters for [`SpectralDenoiser`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DenoiseConfig {
    /// Decision-directed a priori SNR smoothing constant `alpha` (default `0.96`).
    pub alpha_dd: f32,
    /// Spectral gain floor in dB (default `-18.0` dB Balanced, `-24.0` dB Aggressive).
    pub gain_floor_db: f32,
    /// Noise PSD over-subtraction factor (`1.0` Balanced, `1.35` Aggressive).
    pub over_subtraction: f32,
    /// Pre-FFT 2nd-order Butterworth high-pass rumble cutoff in Hz (default `75.0`).
    pub high_pass_hz: f32,
}

impl DenoiseConfig {
    pub fn for_mode(mode: DenoiseMode) -> Self {
        match mode {
            DenoiseMode::Off | DenoiseMode::Balanced => DenoiseConfig {
                alpha_dd: 0.96,
                gain_floor_db: -18.0,
                over_subtraction: 1.0,
                high_pass_hz: RUMBLE_HP_HZ,
            },
            DenoiseMode::Aggressive => DenoiseConfig {
                alpha_dd: 0.96,
                gain_floor_db: -24.0,
                over_subtraction: 1.15,
                high_pass_hz: RUMBLE_HP_HZ,
            },
        }
    }

    #[inline]
    fn gain_floor_linear(&self) -> f32 {
        10.0f32.powf(self.gain_floor_db.clamp(-40.0, 0.0) / 20.0)
    }
}

/// 2nd-order Butterworth high-pass biquad (Direct Form II Transposed in `f64`).
#[derive(Clone, Debug)]
struct BiquadHp {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl BiquadHp {
    fn butterworth(cutoff_hz: f32, sample_rate: f32) -> Self {
        let fc = f64::from(cutoff_hz.clamp(10.0, sample_rate * 0.45));
        let fs = f64::from(sample_rate);
        let w0 = std::f64::consts::TAU * fc / fs;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        BiquadHp {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn process_sample(&mut self, sample: f32) -> f32 {
        let x = f64::from(sample);
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y as f32
    }
}

/// Pure-Rust, zero-allocation, table-driven in-place 512-point radix-2 FFT.
#[derive(Clone)]
struct Radix2Fft512 {
    bit_rev: [u16; DENOISE_FFT],
    twiddle_re: [f32; DENOISE_FFT / 2],
    twiddle_im: [f32; DENOISE_FFT / 2],
}

impl Radix2Fft512 {
    fn new() -> Self {
        let mut bit_rev = [0u16; DENOISE_FFT];
        for (i, slot) in bit_rev.iter_mut().enumerate() {
            let mut x = i;
            let mut r = 0usize;
            for _ in 0..9 {
                r = (r << 1) | (x & 1);
                x >>= 1;
            }
            *slot = r as u16;
        }
        let mut twiddle_re = [0.0f32; DENOISE_FFT / 2];
        let mut twiddle_im = [0.0f32; DENOISE_FFT / 2];
        for k in 0..(DENOISE_FFT / 2) {
            let angle = -TAU * (k as f32) / (DENOISE_FFT as f32);
            twiddle_re[k] = angle.cos();
            twiddle_im[k] = angle.sin();
        }
        Radix2Fft512 {
            bit_rev,
            twiddle_re,
            twiddle_im,
        }
    }

    fn forward(&self, re: &mut [f32; DENOISE_FFT], im: &mut [f32; DENOISE_FFT]) {
        for i in 0..DENOISE_FFT {
            let j = self.bit_rev[i] as usize;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut half = 1usize;
        let mut step = DENOISE_FFT / 2;
        while half < DENOISE_FFT {
            let len = half << 1;
            let mut start = 0usize;
            while start < DENOISE_FFT {
                let mut tw = 0usize;
                for k in 0..half {
                    let wr = self.twiddle_re[tw];
                    let wi = self.twiddle_im[tw];
                    let i0 = start + k;
                    let i1 = i0 + half;
                    let ur = re[i0];
                    let ui = im[i0];
                    let vr = re[i1];
                    let vi = im[i1];
                    let tr = wr * vr - wi * vi;
                    let ti = wr * vi + wi * vr;
                    re[i0] = ur + tr;
                    im[i0] = ui + ti;
                    re[i1] = ur - tr;
                    im[i1] = ui - ti;
                    tw += step;
                }
                start += len;
            }
            half = len;
            step >>= 1;
        }
    }

    /// Inverse 512-point FFT (conjugate -> forward -> conjugate & scale `1/N`).
    fn inverse(&self, re: &mut [f32; DENOISE_FFT], im: &mut [f32; DENOISE_FFT]) {
        for v in im.iter_mut() {
            *v = -*v;
        }
        self.forward(re, im);
        const INV_N: f32 = 1.0 / (DENOISE_FFT as f32);
        for v in re.iter_mut().take(DENOISE_FRAME) {
            *v *= INV_N;
        }
    }
}

/// Fast, `< 2e-7` accurate rational approximation of the exponential integral
/// `E_1(v) = integral_v^inf (exp(-t) / t) dt` (Abramowitz & Stegun 5.1.53 / 5.1.56).
#[inline]
fn exp_int_e1(v: f32) -> f32 {
    if v >= 20.0 {
        return 0.0;
    }
    let v = v.max(1e-7);
    if v <= 1.0 {
        -v.ln()
            - 0.577_215_66
            + v * (0.999_991_93
                + v * (-0.249_910_55
                    + v * (0.055_199_68 + v * (-0.009_760_04 + v * 0.001_078_57))))
    } else {
        let num = (((v + 8.573_329) * v + 18.059_017) * v + 8.634_761) * v + 0.267_773_73;
        let den = (((v + 9.573_322) * v + 25.632_956) * v + 21.099_653) * v + 3.958_497;
        ((-v).exp() / v) * (num / den)
    }
}

/// Zero-allocation-per-frame real-time spectral fan-noise suppressor.
pub struct SpectralDenoiser {
    mode: DenoiseMode,
    config: DenoiseConfig,
    hp: BiquadHp,
    fft: Radix2Fft512,
    window: [f32; DENOISE_FRAME],
    input_frame: [f32; DENOISE_FRAME],
    ola_tail: [f32; DENOISE_HOP],
    fft_re: [f32; DENOISE_FFT],
    fft_im: [f32; DENOISE_FFT],
    smoothed_psd: [f32; DENOISE_BINS],
    noise_psd: [f32; DENOISE_BINS],
    prev_clean_psd: [f32; DENOISE_BINS],
    spp_smooth: [f32; DENOISE_BINS],
    cur_min: [f32; DENOISE_BINS],
    sub_min: [[f32; DENOISE_BINS]; MIN_SUB_WINDOWS],
    sub_idx: usize,
    sub_count: usize,
    sub_filled: usize,
    frames: u64,
    pending: Vec<f32>,
}

impl Default for SpectralDenoiser {
    fn default() -> Self {
        Self::new(DenoiseMode::default())
    }
}

impl SpectralDenoiser {
    pub fn new(mode: DenoiseMode) -> Self {
        Self::with_config(mode, DenoiseConfig::for_mode(mode))
    }

    pub fn with_config(mode: DenoiseMode, config: DenoiseConfig) -> Self {
        let mut window = [0.0f32; DENOISE_FRAME];
        for (n, w) in window.iter_mut().enumerate() {
            // Square-root Hann window (`w_a[n] * w_s[n] == Hann(n)`, exact 50% COLA):
            // tapers both analysis and synthesis frames to eliminate block-edge artifacts.
            *w = (PI * (n as f32 + 0.5) / DENOISE_FRAME as f32).sin();
        }
        SpectralDenoiser {
            mode,
            config,
            hp: BiquadHp::butterworth(config.high_pass_hz, crate::RATE as f32),
            fft: Radix2Fft512::new(),
            window,
            input_frame: [0.0; DENOISE_FRAME],
            ola_tail: [0.0; DENOISE_HOP],
            fft_re: [0.0; DENOISE_FFT],
            fft_im: [0.0; DENOISE_FFT],
            smoothed_psd: [PSD_FLOOR; DENOISE_BINS],
            noise_psd: [PSD_FLOOR; DENOISE_BINS],
            prev_clean_psd: [0.0; DENOISE_BINS],
            spp_smooth: [0.0; DENOISE_BINS],
            cur_min: [f32::MAX; DENOISE_BINS],
            sub_min: [[f32::MAX; DENOISE_BINS]; MIN_SUB_WINDOWS],
            sub_idx: 0,
            sub_count: 0,
            sub_filled: 0,
            frames: 0,
            pending: Vec::with_capacity(DENOISE_HOP * 2),
        }
    }

    pub fn mode(&self) -> DenoiseMode {
        self.mode
    }

    pub fn config(&self) -> DenoiseConfig {
        self.config
    }

    pub fn set_mode(&mut self, mode: DenoiseMode) {
        self.mode = mode;
        self.config = DenoiseConfig::for_mode(mode);
        self.hp = BiquadHp::butterworth(self.config.high_pass_hz, crate::RATE as f32);
    }

    pub fn reset(&mut self) {
        self.hp.reset();
        self.input_frame.fill(0.0);
        self.ola_tail.fill(0.0);
        self.fft_re.fill(0.0);
        self.fft_im.fill(0.0);
        self.smoothed_psd.fill(PSD_FLOOR);
        self.noise_psd.fill(PSD_FLOOR);
        self.prev_clean_psd.fill(0.0);
        self.spp_smooth.fill(0.0);
        self.cur_min.fill(f32::MAX);
        for slot in &mut self.sub_min {
            slot.fill(f32::MAX);
        }
        self.sub_idx = 0;
        self.sub_count = 0;
        self.sub_filled = 0;
        self.frames = 0;
        self.pending.clear();
    }

    /// Processes a single 10 ms hop (`160` samples @ 16 kHz) in place with ZERO heap allocations.
    ///
    /// Algorithmic delay in active modes is `160` samples (`10 ms`).
    pub fn process_hop(&mut self, input: &[f32; DENOISE_HOP], output: &mut [f32; DENOISE_HOP]) {
        if self.mode == DenoiseMode::Off {
            output.copy_from_slice(input);
            return;
        }

        // Shift overlap buffer and filter new 10 ms hop through 75 Hz Butterworth HPF.
        self.input_frame.copy_within(DENOISE_HOP..DENOISE_FRAME, 0);
        for i in 0..DENOISE_HOP {
            self.input_frame[DENOISE_HOP + i] = self.hp.process_sample(input[i]);
        }

        // Window into zero-padded 512-point FFT buffer.
        for i in 0..DENOISE_FRAME {
            self.fft_re[i] = self.input_frame[i] * self.window[i];
        }
        self.fft_re[DENOISE_FRAME..].fill(0.0);
        self.fft_im.fill(0.0);

        self.fft.forward(&mut self.fft_re, &mut self.fft_im);

        let alpha_dd = self.config.alpha_dd.clamp(0.5, 0.995);
        let gain_floor = self.config.gain_floor_linear();
        let log_gain_floor = gain_floor.ln();
        let over_sub = self.config.over_subtraction.max(0.5);
        let init_frames = 8u64;
        let in_init = self.frames < init_frames;
        let alpha_d = 0.92f32;
        let rumble_cut_bin = ((self.config.high_pass_hz * DENOISE_FFT as f32)
            / crate::RATE as f32)
            .floor() as usize;
        // Prior absence-to-presence ratio P(H0)/P(H1) for OM-LSA soft gain weighting
        // with `XI_OM = 8.0` (+9 dB) so stationary fan bins drop cleanly to the gain floor
        // while speech harmonics (+5 dB and up) pass at MMSE-LSA unity.
        const XI_OM: f32 = 8.0;
        let q_om = if self.mode == DenoiseMode::Aggressive {
            3.2f32
        } else {
            2.6f32
        };

        for k in 0..DENOISE_BINS {
            let re = self.fft_re[k];
            let im = self.fft_im[k];
            let power = (re * re + im * im).max(PSD_FLOOR);
            let mut spp_est = 0.0f32;

            if self.frames == 0 {
                // Frame 0 only has the second half filled (`DENOISE_HOP..DENOISE_FRAME`),
                // so double power to match full-frame energy without seeding Rayleigh nulls.
                let init_p = (2.0 * power).max(PSD_FLOOR);
                self.smoothed_psd[k] = init_p;
                self.noise_psd[k] = init_p;
                self.cur_min[k] = f32::MAX;
                for w in 0..MIN_SUB_WINDOWS {
                    self.sub_min[w][k] = f32::MAX;
                }
            } else if in_init {
                // Unbiased Welch periodogram average across frames 1..8 locks all 257 bins
                // onto the true broadband + tonal fan floor with 8x lower variance.
                let n = self.frames as f32;
                let avg = if self.frames == 1 {
                    power
                } else {
                    ((n - 1.0) * self.noise_psd[k] + power) / n
                };
                self.noise_psd[k] = avg.max(PSD_FLOOR);
                self.smoothed_psd[k] = avg.max(PSD_FLOOR);
                if self.frames == init_frames - 1 {
                    self.cur_min[k] = self.smoothed_psd[k];
                    for w in 0..MIN_SUB_WINDOWS {
                        self.sub_min[w][k] = self.smoothed_psd[k];
                    }
                }
            } else {
                // Asymmetric periodogram smoothing: smooths upward noise spikes while
                // tracking speech-offset drops quickly to eliminate post-syllable hangover.
                let s = if power < self.smoothed_psd[k] {
                    0.55 * self.smoothed_psd[k] + 0.45 * power
                } else {
                    0.78 * self.smoothed_psd[k] + 0.22 * power
                };
                self.smoothed_psd[k] = s;
                if s < self.cur_min[k] {
                    self.cur_min[k] = s;
                }

                // Gerkmann-Hendriks MMSE-SPP posterior speech presence probability.
                let inv_noise = 1.0 / self.noise_psd[k].max(PSD_FLOOR);
                let gamma_raw = (power * inv_noise).clamp(0.0, 200.0);
                let gamma_smooth = (s * inv_noise).clamp(0.0, 200.0);
                let exp_s = (-gamma_smooth * XI_H1_LINEAR / (1.0 + XI_H1_LINEAR)).max(-50.0);
                let spp = 1.0 / (1.0 + (1.0 + XI_H1_LINEAR) * exp_s.exp());
                self.spp_smooth[k] = 0.90 * self.spp_smooth[k] + 0.10 * spp;

                let gamma_om = gamma_smooth.max(0.65 * gamma_raw);
                let exp_om = (-gamma_om * XI_OM / (1.0 + XI_OM)).max(-50.0);
                spp_est = 1.0 / (1.0 + q_om * (1.0 + XI_OM) * exp_om.exp());

                let safe_obs = power.min(4.0 * self.noise_psd[k]);
                let expected_noise = (1.0 - spp) * safe_obs + spp * self.noise_psd[k];
                let mut n_psd =
                    (alpha_d * self.noise_psd[k] + (1.0 - alpha_d) * expected_noise).max(PSD_FLOOR);

                // Minimum-statistics tracking guard tracks rising/falling stationary fan noise
                // across a 1.5 s horizon without pulling speech formants into the noise floor.
                if self.sub_filled >= 2 {
                    let mut s_min = self.cur_min[k];
                    for w in 0..self.sub_filled {
                        let m = self.sub_min[w][k];
                        if m < s_min {
                            s_min = m;
                        }
                    }
                    let ms_est = (MIN_STAT_BIAS * s_min).max(PSD_FLOOR);
                    if n_psd < ms_est {
                        n_psd = 0.90 * n_psd + 0.10 * ms_est;
                    } else if n_psd > 2.5 * ms_est {
                        n_psd = 0.75 * n_psd + 0.25 * ms_est;
                    }
                }
                self.noise_psd[k] = n_psd;
            }

            // Two-Step Noise Reduction (TSNR, Plapous & Scalart 2006) + Ephraim-Malah MMSE-LSA:
            // Step 1 computes classic decision-directed a priori SNR (`alpha = 0.96`) to suppress
            // musical noise; Step 2 removes the 1-frame DD lag on speech onsets/offsets.
            let raw_gamma = (power / self.noise_psd[k].max(PSD_FLOOR)).clamp(1e-4, 1e4);
            let eff_over = if raw_gamma > 3.5 { 1.0 } else { over_sub };
            let eff_noise = (eff_over * self.noise_psd[k]).max(PSD_FLOOR);
            let gamma_k = (power / eff_noise).clamp(1e-4, 1e4);
            let xi_prior = if in_init {
                ((gamma_k - 1.0).max(0.0)).clamp(1e-3, 1e4)
            } else {
                let prev_xi = self.prev_clean_psd[k] / eff_noise;
                let inst_xi = (gamma_k - 1.0).max(0.0);
                let xi_dd = (alpha_dd * prev_xi + (1.0 - alpha_dd) * inst_xi).clamp(1e-3, 1e4);
                let g_dd = xi_dd / (1.0 + xi_dd);
                // Step-2 TSNR eliminates DD hangover while preserving zero-musical-noise floor.
                (alpha_dd * (g_dd * g_dd * gamma_k) + (1.0 - alpha_dd) * inst_xi).clamp(1e-3, 1e4)
            };
            let ratio = xi_prior / (1.0 + xi_prior);
            let v_k = ratio * gamma_k;
            let g_lsa = (ratio * (0.5 * exp_int_e1(v_k)).exp()).clamp(gain_floor, 1.0);
            let p_speech = if in_init { 0.0 } else { spp_est };
            let mut gain = if p_speech <= 0.02 {
                gain_floor
            } else if p_speech >= 0.96 {
                g_lsa
            } else {
                (p_speech * g_lsa.ln() + (1.0 - p_speech) * log_gain_floor)
                    .exp()
                    .clamp(gain_floor, 1.0)
            };
            if k <= rumble_cut_bin {
                gain = gain.min(gain_floor);
            }

            self.fft_re[k] = re * gain;
            self.fft_im[k] = im * gain;
            if k > 0 && k < DENOISE_FFT / 2 {
                let mirror = DENOISE_FFT - k;
                self.fft_re[mirror] = self.fft_re[k];
                self.fft_im[mirror] = -self.fft_im[k];
            }
            self.prev_clean_psd[k] = (gain * gain) * power;
        }

        // Advance minimum-statistics sub-window ring after Welch initialization completes.
        self.frames += 1;
        if self.frames > init_frames {
            self.sub_count += 1;
            if self.sub_count >= MIN_SUB_FRAMES {
                self.sub_min[self.sub_idx] = self.cur_min;
                self.sub_idx = (self.sub_idx + 1) % MIN_SUB_WINDOWS;
                self.sub_filled = (self.sub_filled + 1).min(MIN_SUB_WINDOWS);
                self.cur_min = self.smoothed_psd;
                self.sub_count = 0;
            }
        }

        self.fft.inverse(&mut self.fft_re, &mut self.fft_im);

        // Synthesis sqrt-Hann windowing + 50% overlap-add (`w_a * w_s == Hann`).
        for i in 0..DENOISE_HOP {
            output[i] = self.ola_tail[i] + self.fft_re[i] * self.window[i];
            self.ola_tail[i] = self.fft_re[DENOISE_HOP + i] * self.window[DENOISE_HOP + i];
        }
    }

    /// Streams arbitrarily sized 16 kHz chunks through the denoiser, returning whole 10 ms hops.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if self.mode == DenoiseMode::Off {
            self.pending.clear();
            return input.to_vec();
        }
        self.pending.extend_from_slice(input);
        let hops = self.pending.len() / DENOISE_HOP;
        if hops == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(hops * DENOISE_HOP);
        let mut hop_in = [0.0f32; DENOISE_HOP];
        let mut hop_out = [0.0f32; DENOISE_HOP];
        for h in 0..hops {
            let start = h * DENOISE_HOP;
            hop_in.copy_from_slice(&self.pending[start..start + DENOISE_HOP]);
            self.process_hop(&hop_in, &mut hop_out);
            out.extend_from_slice(&hop_out);
        }
        self.pending.drain(..hops * DENOISE_HOP);
        out
    }

    /// Flushes any trailing buffered samples plus the 10 ms OLA latency tail.
    pub fn flush(&mut self) -> Vec<f32> {
        if self.mode == DenoiseMode::Off {
            return std::mem::take(&mut self.pending);
        }
        let rem = self.pending.len();
        let mut out = Vec::with_capacity(rem + DENOISE_HOP);
        if rem > 0 {
            let mut pad = [0.0f32; DENOISE_HOP];
            pad[..rem].copy_from_slice(&self.pending);
            self.pending.clear();
            let mut hop_out = [0.0f32; DENOISE_HOP];
            self.process_hop(&pad, &mut hop_out);
            out.extend_from_slice(&hop_out);
        }
        let zeros = [0.0f32; DENOISE_HOP];
        let mut tail = [0.0f32; DENOISE_HOP];
        self.process_hop(&zeros, &mut tail);
        out.extend_from_slice(&tail[..rem.max(DENOISE_HOP)]);
        out
    }

    /// Average estimated stationary noise-floor level across speech bins (80 Hz..8 kHz) in dBFS.
    pub fn noise_floor_db(&self) -> f32 {
        let bins = &self.noise_psd[3..];
        let mean = bins.iter().sum::<f32>() / (bins.len().max(1) as f32 * DENOISE_FFT as f32);
        (10.0 * mean.max(PSD_FLOOR).log10()).max(-120.0)
    }
}

/// Applies the standalone 2nd-order Butterworth high-pass rumble filter (`cutoff_hz` @ 16 kHz).
pub fn high_pass_rumble(input: &[f32], cutoff_hz: f32) -> Vec<f32> {
    let mut hp = BiquadHp::butterworth(cutoff_hz, crate::RATE as f32);
    input.iter().map(|&s| hp.process_sample(s)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radix2_fft_roundtrips_impulses_and_tones() {
        let fft = Radix2Fft512::new();
        let mut re = [0.0f32; DENOISE_FFT];
        let mut im = [0.0f32; DENOISE_FFT];
        let mut orig = [0.0f32; DENOISE_FRAME];
        for (n, dst) in orig.iter_mut().enumerate() {
            let v = (TAU * 440.0 * n as f32 / 16_000.0).sin()
                + 0.4 * (TAU * 1760.0 * n as f32 / 16_000.0).cos();
            *dst = v;
            re[n] = v;
        }
        fft.forward(&mut re, &mut im);
        fft.inverse(&mut re, &mut im);
        let max_err = orig
            .iter()
            .zip(&re[..DENOISE_FRAME])
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max_err < 1e-4, "FFT roundtrip max_err={max_err}");
    }

    #[test]
    fn butterworth_hp_strips_sub_bass_rumble_and_preserves_speech_band() {
        let mut hp = BiquadHp::butterworth(RUMBLE_HP_HZ, 16_000.0);
        let run_tone = |hp: &mut BiquadHp, hz: f32| {
            hp.reset();
            let mut in_e = 0.0f64;
            let mut out_e = 0.0f64;
            for i in 0..8000 {
                let s = (TAU * hz * i as f32 / 16_000.0).sin();
                let y = hp.process_sample(s);
                if i >= 2000 {
                    in_e += f64::from(s * s);
                    out_e += f64::from(y * y);
                }
            }
            10.0 * (out_e / in_e).log10()
        };
        let atten_30 = run_tone(&mut hp, 30.0);
        let atten_75 = run_tone(&mut hp, 75.0);
        let atten_400 = run_tone(&mut hp, 400.0);
        assert!(atten_30 < -14.0, "30 Hz should be stripped: {atten_30:.2} dB");
        assert!((atten_75 + 3.01).abs() < 0.35, "75 Hz cutoff: {atten_75:.2} dB");
        assert!(atten_400 > -0.25, "400 Hz should pass cleanly: {atten_400:.2} dB");
    }

    #[test]
    fn off_mode_is_bit_exact_passthrough() {
        let mut denoise = SpectralDenoiser::new(DenoiseMode::Off);
        let input = [0.25f32; DENOISE_HOP];
        let mut output = [0.0f32; DENOISE_HOP];
        denoise.process_hop(&input, &mut output);
        assert_eq!(input, output);
    }

    #[test]
    fn exp_int_e1_matches_reference_values() {
        // Reference values from Abramowitz & Stegun Table 5.1:
        // E1(0.1) = 1.82292396, E1(1.0) = 0.21938393, E1(5.0) = 0.00114830
        assert!((exp_int_e1(0.1) - 1.822_924).abs() < 1e-4);
        assert!((exp_int_e1(1.0) - 0.219_384).abs() < 1e-4);
        assert!((exp_int_e1(5.0) - 0.001_148).abs() < 1e-4);
    }
}
