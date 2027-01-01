//! Acoustic Echo Cancellation (AEC): takes what the speaker plays out of what
//! the microphone hears, so voice never self-transcribes its own TTS while
//! preserving instant human barge-in.
//!
//! Combines:
//! - [`NlmsAec`]: pure-Rust time-domain Normalized LMS (NLMS) adaptive echo filter
//!   (`128..=256` taps @ 16 kHz) with step size `mu`, regularization `eps`, and dual
//!   Geigel + energy-ratio double-talk detection (DTD) that freezes weights during
//!   human barge-in so filter taps never diverge.
//! - [`Echo`]: backwards-compatible hybrid canceller cascading `NlmsAec` (near-field
//!   `0..16 ms` acoustic path with shadow-commit safety) and WebRTC AEC3 (`sonora`)
//!   for long OS audio-buffer delays (`16..250 ms`) and clock drift.

use std::collections::VecDeque;

use sonora::{
    config::{EchoCanceller, EchoCanceller3Config, HighPassFilter, NoiseSuppression},
    AudioProcessing, Config, StreamConfig,
};

/// 10 ms at 16 kHz, the canonical AEC frame block.
pub const BLOCK: usize = 160;
/// Default NLMS filter length at 16 kHz (`256` taps = `16 ms` direct + early room path).
pub const DEFAULT_NLMS_TAPS: usize = 256;

/// The canceller rests once nothing has been played for a second.
const TAIL: usize = 100;
const MAX_FAR_QUEUE_BLOCKS: usize = 64;

/// Configuration for the pure-Rust time-domain [`NlmsAec`] adaptive filter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NlmsConfig {
    /// Number of FIR filter taps at 16 kHz (recommended `128..=256`, default `256`).
    pub taps: usize,
    /// Normalized adaptation step size `mu` in `(0.0, 1.0]` (default `0.45`).
    pub mu: f32,
    /// Regularization constant `eps` preventing division-by-zero on silence (default `1e-4`).
    pub eps: f32,
    /// Geigel double-talk threshold `|d[n]| / max(|x[n..n-L]|)` (default `0.85`).
    pub geigel_threshold: f32,
    /// Energy-ratio double-talk threshold: once converged, freeze weights whenever
    /// fast residual power exceeds `energy_ratio_threshold * estimated_echo_power` (default `0.45`).
    pub energy_ratio_threshold: f32,
    /// Minimum far-end frame power required to adapt weights (default `1e-6`).
    pub min_far_power: f32,
    /// Hangover duration in samples after double-talk detection (default `640` = 40 ms @ 16 kHz).
    pub dtd_hangover: usize,
    /// Mild per-sample leaky-NLMS weight decay for long-term numerical stability.
    pub leakage: f32,
}

impl Default for NlmsConfig {
    fn default() -> Self {
        NlmsConfig {
            taps: DEFAULT_NLMS_TAPS,
            mu: 0.45,
            eps: 1e-4,
            geigel_threshold: 0.85,
            energy_ratio_threshold: 0.25,
            min_far_power: 1e-6,
            dtd_hangover: 640,
            leakage: 1.0 - 1e-6,
        }
    }
}

/// Live telemetry reported by [`NlmsAec`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NlmsStats {
    /// Smoothed Echo Return Loss Enhancement in dB.
    pub erle_db: f32,
    /// True when the double-talk detector is currently freezing filter adaptation.
    pub double_talk: bool,
    /// Number of 10 ms hops where double-talk froze weight adaptation.
    pub dtd_frames: u64,
    /// Number of 10 ms hops where filter weights adapted on far-end echo.
    pub adapted_frames: u64,
    /// L2 norm of the learned acoustic impulse response filter.
    pub weight_norm: f32,
}

/// Pure-Rust, zero-allocation-per-frame time-domain Normalized LMS (NLMS) acoustic
/// echo canceller with Geigel + energy-ratio double-talk detection (DTD).
pub struct NlmsAec {
    config: NlmsConfig,
    /// Learned FIR impulse response `w[0..taps]`.
    weights: Vec<f32>,
    /// Double-buffered delay line (`2 * taps`) so `&ref_line[head..head + taps]`
    /// is always contiguous `[x[n], x[n-1], ..., x[n-L+1]]` with zero modulo math.
    ref_line: Vec<f32>,
    head: usize,
    ref_energy: f32,
    far_peak_env: f32,
    p_far: f32,
    p_near: f32,
    p_echo: f32,
    p_err: f32,
    /// Slow smoothed ERLE ratio `p_near / p_err` during single-talk convergence.
    erle_ratio: f32,
    /// Tracked single-talk coupling gain `sqrt(p_echo / p_far)` to avoid false Geigel triggers.
    coupling_gain: f32,
    hangover: usize,
    double_talk: bool,
    dtd_frames: u64,
    adapted_frames: u64,
    samples_since_recalc: usize,
}

impl Default for NlmsAec {
    fn default() -> Self {
        Self::new(NlmsConfig::default())
    }
}

impl NlmsAec {
    pub fn new(mut config: NlmsConfig) -> Self {
        config.taps = config.taps.clamp(16, 2048);
        config.mu = config.mu.clamp(0.01, 1.0);
        config.eps = config.eps.max(1e-8);
        let taps = config.taps;
        NlmsAec {
            config,
            weights: vec![0.0; taps],
            ref_line: vec![0.0; taps * 2],
            head: 0,
            ref_energy: 0.0,
            far_peak_env: 0.0,
            p_far: 0.0,
            p_near: 0.0,
            p_echo: 0.0,
            p_err: 0.0,
            erle_ratio: 1.0,
            coupling_gain: 0.35,
            hangover: 0,
            double_talk: false,
            dtd_frames: 0,
            adapted_frames: 0,
            samples_since_recalc: 0,
        }
    }

    pub fn config(&self) -> NlmsConfig {
        self.config
    }

    pub fn weights(&self) -> &[f32] {
        &self.weights
    }

    pub fn is_double_talk(&self) -> bool {
        self.double_talk
    }

    pub fn erle_db(&self) -> f32 {
        (10.0 * self.erle_ratio.max(1.0).log10()).clamp(0.0, 60.0)
    }

    pub fn stats(&self) -> NlmsStats {
        let weight_norm = self.weights.iter().map(|w| w * w).sum::<f32>().sqrt();
        NlmsStats {
            erle_db: self.erle_db(),
            double_talk: self.double_talk,
            dtd_frames: self.dtd_frames,
            adapted_frames: self.adapted_frames,
            weight_norm,
        }
    }

    pub fn reset(&mut self) {
        self.weights.fill(0.0);
        self.ref_line.fill(0.0);
        self.head = 0;
        self.ref_energy = 0.0;
        self.far_peak_env = 0.0;
        self.p_far = 0.0;
        self.p_near = 0.0;
        self.p_echo = 0.0;
        self.p_err = 0.0;
        self.erle_ratio = 1.0;
        self.coupling_gain = 0.35;
        self.hangover = 0;
        self.double_talk = false;
        self.dtd_frames = 0;
        self.adapted_frames = 0;
        self.samples_since_recalc = 0;
    }

    /// Processes a single `(far, near)` sample pair at 16 kHz with ZERO heap allocations.
    #[inline]
    pub fn process_sample(&mut self, far: f32, near: f32) -> f32 {
        let taps = self.config.taps;
        self.head = if self.head == 0 {
            taps - 1
        } else {
            self.head - 1
        };
        let evicted = self.ref_line[self.head];
        self.ref_line[self.head] = far;
        self.ref_line[self.head + taps] = far;
        self.ref_energy = (self.ref_energy - evicted * evicted + far * far).max(0.0);

        let x = &self.ref_line[self.head..self.head + taps];
        let y_hat = dot4(&self.weights, x);
        let err = near - y_hat;

        // Fast (~8 ms) exponential envelope & power trackers.
        const BETA: f32 = 0.992;
        const ONE_MINUS_BETA: f32 = 1.0 - BETA;
        self.p_far = BETA * self.p_far + ONE_MINUS_BETA * far * far;
        self.p_near = BETA * self.p_near + ONE_MINUS_BETA * near * near;
        self.p_echo = BETA * self.p_echo + ONE_MINUS_BETA * y_hat * y_hat;
        self.p_err = BETA * self.p_err + ONE_MINUS_BETA * err * err;

        let abs_far = far.abs();
        self.far_peak_env = (self.far_peak_env * 0.994).max(abs_far);

        let far_active = self.p_far > self.config.min_far_power;
        let converged = self.erle_ratio > (2.5 / self.config.energy_ratio_threshold.max(0.05))
            && self.p_echo > self.config.min_far_power * 0.25;

        // Dual Double-Talk Detector:
        // 1. RMS-stabilized Geigel detector: compares short-term capture RMS against
        //    far-end RMS + peak envelope so multi-tap RIRs (`sum(|h|) > L2(h)`) never
        //    false-trip during single-talk while strong near-end barge-in freezes at once.
        let geigel_bound = self.config.geigel_threshold.max(1.55 * self.coupling_gain);
        let geigel_trip = far_active
            && self.far_peak_env > 1e-4
            && self.p_near > (geigel_bound * geigel_bound) * self.p_far
            && near.abs() > geigel_bound * self.far_peak_env
            && self.p_near > self.config.min_far_power * 2.0;

        // 2. Energy-ratio & sample-0 residual-spike detector: once well converged
        //    (`erle_ratio > 2.5 / threshold`), freezes weights on the exact sample human
        //    barge-in arrives without ever halting single-talk convergence on broadband noise.
        let err_sq = err * err;
        let instant_spike = converged
            && self.erle_ratio > 16.0
            && err_sq > 0.50 * self.p_echo
            && err_sq > 36.0 * self.p_err.max(1e-10)
            && near * near > 1.25 * self.p_echo;
        let energy_trip = converged
            && self.p_err > self.config.energy_ratio_threshold * self.p_echo
            && self.p_near > 1.15 * self.p_echo;

        if geigel_trip || energy_trip || instant_spike {
            self.hangover = self.config.dtd_hangover;
        } else if self.hangover > 0 {
            self.hangover -= 1;
        }
        self.double_talk = self.hangover > 0;

        if !self.double_talk && far_active && self.ref_energy > self.config.min_far_power {
            let step = self.config.mu * err / (self.ref_energy + self.config.eps);
            axpy4(&mut self.weights, x, step);

            // Track convergence metrics strictly during single-talk.
            if self.p_near > self.config.min_far_power * 0.5 {
                let inst_erle = (self.p_near / self.p_err.max(1e-12)).clamp(1.0, 10_000.0);
                self.erle_ratio = 0.996 * self.erle_ratio + 0.004 * inst_erle;
                let gain = (self.p_echo / self.p_far.max(1e-12)).sqrt().clamp(0.05, 1.2);
                self.coupling_gain = 0.998 * self.coupling_gain + 0.002 * gain;
            }
        }

        self.samples_since_recalc += 1;
        if self.samples_since_recalc >= BLOCK {
            self.samples_since_recalc = 0;
            self.ref_energy = sum_sq4(&self.ref_line[self.head..self.head + taps]);
            let block_leak = self.config.leakage.powi(BLOCK as i32);
            if block_leak < 1.0 && !self.double_talk {
                for w in &mut self.weights {
                    *w *= block_leak;
                }
            }
        }

        err
    }

    /// Processes a block of matched `(far, near)` samples into `out` with ZERO heap allocations.
    pub fn process_block(&mut self, far: &[f32], near: &[f32], out: &mut [f32]) {
        let len = far.len().min(near.len()).min(out.len());
        let mut saw_dtd = false;
        let mut saw_adapt = false;
        for i in 0..len {
            out[i] = self.process_sample(far[i], near[i]);
            if self.double_talk {
                saw_dtd = true;
            } else if self.p_far > self.config.min_far_power {
                saw_adapt = true;
            }
        }
        if saw_dtd {
            self.dtd_frames += 1;
        } else if saw_adapt {
            self.adapted_frames += 1;
        }
    }
}

/// Bounds-check-free 4-wide dot product using fixed-size array chunks (`as_chunks::<4>`).
#[inline]
fn dot4(a: &[f32], b: &[f32]) -> f32 {
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let (ca, ra) = a.as_chunks::<4>();
    let (cb, rb) = b.as_chunks::<4>();
    for (&[a0, a1, a2, a3], &[b0, b1, b2, b3]) in ca.iter().zip(cb) {
        s0 += a0 * b0;
        s1 += a1 * b1;
        s2 += a2 * b2;
        s3 += a3 * b3;
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for (&xa, &xb) in ra.iter().zip(rb) {
        sum += xa * xb;
    }
    sum
}

/// Bounds-check-free 4-wide NLMS weight update `w[i] += step * x[i]`.
#[inline]
fn axpy4(w: &mut [f32], x: &[f32], step: f32) {
    let (cw, rw) = w.as_chunks_mut::<4>();
    let (cx, rx) = x.as_chunks::<4>();
    for ([w0, w1, w2, w3], &[x0, x1, x2, x3]) in cw.iter_mut().zip(cx) {
        *w0 += step * x0;
        *w1 += step * x1;
        *w2 += step * x2;
        *w3 += step * x3;
    }
    for (ww, &xx) in rw.iter_mut().zip(rx) {
        *ww += step * xx;
    }
}

#[inline]
fn sum_sq4(x: &[f32]) -> f32 {
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let (cx, rx) = x.as_chunks::<4>();
    for &[x0, x1, x2, x3] in cx {
        s0 += x0 * x0;
        s1 += x1 * x1;
        s2 += x2 * x2;
        s3 += x3 * x3;
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for &xx in rx {
        sum += xx * xx;
    }
    sum
}

/// Hybrid acoustic echo canceller pairing pure-Rust [`NlmsAec`] (instant near-field
/// cancellation with double-talk weight freeze) with optional WebRTC AEC3 (`sonora`)
/// for long audio-driver delays and speaker/mic clock drift.
pub struct Echo {
    apm: Option<AudioProcessing>,
    nlms: NlmsAec,
    far: Vec<f32>,
    near: Vec<f32>,
    /// Lockstep 10 ms far-end blocks queued for `nlms` alignment across arbitrary chunk sizes.
    far_blocks: VecDeque<[f32; BLOCK]>,
    /// Blocks since anything but silence was played.
    since: usize,
}

impl Default for Echo {
    fn default() -> Self {
        Self::with_nlms_config(NlmsConfig::default())
    }
}

impl Echo {
    /// Hybrid canceller (`NlmsAec` + WebRTC AEC3) using custom NLMS settings.
    pub fn with_nlms_config(nlms_config: NlmsConfig) -> Self {
        let config = Config {
            echo_canceller: Some(EchoCanceller::default()),
            high_pass_filter: Some(HighPassFilter::default()),
            // What the canceller leaves of a reply is quiet and formless;
            // without this it still reads as a person.
            noise_suppression: Some(NoiseSuppression::default()),
            ..Config::default()
        };
        let stream = StreamConfig::new(crate::RATE, 1);
        // A speaker beside the microphone leaves its room ringing: the
        // canceller is told the echo dies slowly, so the tail of a reply is
        // not taken for a voice. Fast delay hysteresis (`1` block) keeps AEC3
        // locked even under 200 ppm speaker/mic clock drift.
        let mut room = EchoCanceller3Config::default();
        room.ep_strength.default_len = 0.9;
        room.ep_strength.nearend_len = 0.9;
        room.delay.hysteresis_limit_blocks = 1;
        let apm = AudioProcessing::builder()
            .config(config)
            .echo_canceller3_config(room)
            .capture_config(stream)
            .render_config(stream)
            .build();
        Echo {
            apm: Some(apm),
            nlms: NlmsAec::new(nlms_config),
            far: Vec::new(),
            near: Vec::new(),
            far_blocks: VecDeque::with_capacity(MAX_FAR_QUEUE_BLOCKS),
            since: TAIL,
        }
    }

    /// Pure-Rust standalone NLMS canceller (no `sonora` AEC3 post-stage).
    pub fn nlms_only(nlms_config: NlmsConfig) -> Self {
        Echo {
            apm: None,
            nlms: NlmsAec::new(nlms_config),
            far: Vec::new(),
            near: Vec::new(),
            far_blocks: VecDeque::with_capacity(MAX_FAR_QUEUE_BLOCKS),
            since: TAIL,
        }
    }

    pub fn nlms(&self) -> &NlmsAec {
        &self.nlms
    }

    pub fn nlms_mut(&mut self) -> &mut NlmsAec {
        &mut self.nlms
    }

    pub fn double_talk(&self) -> bool {
        self.nlms.is_double_talk()
    }

    pub fn erle_db(&self) -> f32 {
        self.nlms.erle_db()
    }

    /// What is being played, at 16 kHz.
    pub fn played(&mut self, sound: &[f32]) {
        self.far.extend_from_slice(sound);
        let mut out = [0.0; BLOCK];
        let mut block = [0.0; BLOCK];
        while self.far.len() >= BLOCK {
            block.copy_from_slice(&self.far[..BLOCK]);
            self.far.drain(..BLOCK);
            if block.iter().any(|&s| s != 0.0) {
                self.since = 0;
            }
            if self.far_blocks.len() >= MAX_FAR_QUEUE_BLOCKS {
                self.far_blocks.pop_front();
            }
            self.far_blocks.push_back(block);
            if let Some(apm) = &mut self.apm {
                let _ = apm.process_render_f32(&[&block], &mut [&mut out]);
            }
        }
    }

    /// What the microphone heard, returned without the echo. Whole blocks come
    /// back; the rest waits for the next call.
    pub fn heard(&mut self, sound: &[f32]) -> Vec<f32> {
        self.near.extend_from_slice(sound);
        if self.since >= TAIL {
            self.far_blocks.clear();
            return std::mem::take(&mut self.near);
        }
        let mut clean = Vec::with_capacity(self.near.len());
        let mut block = [0.0; BLOCK];
        let mut nlms_out = [0.0; BLOCK];
        let mut out = [0.0; BLOCK];
        while self.near.len() >= BLOCK {
            block.copy_from_slice(&self.near[..BLOCK]);
            self.near.drain(..BLOCK);
            self.since = self.since.saturating_add(1);

            let far_ref = self.far_blocks.pop_front().unwrap_or([0.0; BLOCK]);
            self.nlms.process_block(&far_ref, &block, &mut nlms_out);

            // In hybrid mode, commit the NLMS output only when it demonstrably
            // achieves >= +6 dB sustained near-field linear cancellation (`0..16 ms`);
            // when headphones are worn or OS audio-driver delay sits beyond 16 ms,
            // pass the raw linear capture untouched to WebRTC AEC3.
            let near_power = sum_sq4(&block);
            let nlms_power = sum_sq4(&nlms_out);
            let stage_in: &[f32; BLOCK] = if self.apm.is_none()
                || (self.nlms.erle_ratio > 4.0 && nlms_power < 0.75 * near_power)
            {
                &nlms_out
            } else {
                &block
            };

            if let Some(apm) = &mut self.apm {
                match apm.process_capture_f32(&[stage_in], &mut [&mut out]) {
                    Ok(()) => clean.extend_from_slice(&out),
                    Err(_) => clean.extend_from_slice(stage_in),
                }
            } else {
                clean.extend_from_slice(stage_in);
            }
        }
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nlms_converges_on_simulated_rir_and_freezes_on_double_talk() {
        let mut aec = NlmsAec::new(NlmsConfig::default());
        let mut rir = vec![0.0f32; 128];
        rir[16] = 0.55;
        rir[34] = -0.22;
        rir[61] = 0.12;
        rir[95] = -0.06;

        let mut seed = 0x1234_5678u32;
        let mut next_sample = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.4
        };

        let n = 16_000 * 2;
        let far: Vec<f32> = (0..n).map(|_| next_sample()).collect();
        let mut near = vec![0.0f32; n];
        for i in 0..n {
            let mut acc = 0.0;
            for (k, &h) in rir.iter().enumerate() {
                if i >= k {
                    acc += h * far[i - k];
                }
            }
            near[i] = acc;
        }
        let mut out = vec![0.0f32; n];
        for ((f, d), o) in far
            .chunks_exact(BLOCK)
            .zip(near.chunks_exact(BLOCK))
            .zip(out.chunks_exact_mut(BLOCK))
        {
            aec.process_block(f, d, o);
        }
        let tail = 16_000;
        let p_in = sum_sq4(&near[tail..]) / tail as f32;
        let p_out = sum_sq4(&out[tail..]) / tail as f32;
        let erle_db = 10.0 * (p_in / p_out.max(1e-12)).log10();
        assert!(erle_db > 25.0, "expected strong NLMS ERLE, got {erle_db:.2} dB");

        // Snapshot weights and inject strong near-end human barge-in.
        let frozen_weights = aec.weights().to_vec();
        let mut barge_out = [0.0f32; BLOCK];
        let mut barge_near = [0.0f32; BLOCK];
        for i in 0..BLOCK {
            let human = 0.35 * (std::f32::consts::TAU * 320.0 * i as f32 / 16_000.0).sin();
            barge_near[i] = near[n - BLOCK + i] + human;
        }
        aec.process_block(&far[n - BLOCK..], &barge_near, &mut barge_out);
        assert!(aec.is_double_talk(), "DTD must engage on barge-in");
        let drift: f32 = aec
            .weights()
            .iter()
            .zip(&frozen_weights)
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            .sqrt();
        assert!(drift < 0.05, "weights diverged during double-talk: {drift:.4}");
    }
}
