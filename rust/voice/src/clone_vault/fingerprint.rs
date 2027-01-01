//! Compact pure-Rust acoustic speaker fingerprinting (YIN F0, spectral centroid/tilt,
//! 12-band log-mel vocal-tract profile, and syllable-envelope speaking rate).

use std::f32::consts::TAU;

use rustfft::{num_complex::Complex32, FftPlanner};

use super::dsp::{resample_polyphase, rms_level};

const ANALYSIS_RATE: u32 = crate::RATE;

/// Compact pure-Rust acoustic speaker fingerprint for verification and deduplication.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SpeakerFingerprint {
    /// Median voiced fundamental pitch F0 in Hz (YIN/McLeod).
    pub f0_median_hz: f32,
    /// Interquartile range (Q75 - Q25) of voiced F0 in Hz.
    pub f0_iqr_hz: f32,
    /// Mean active-speech spectral centroid in Hz.
    pub spectral_centroid_hz: f32,
    /// Spectral tilt across 125..6000 Hz in dB per octave.
    pub spectral_tilt_db_per_oct: f32,
    /// Cepstral-mean-normalized 12-band log-mel vocal-tract summary (80..7600 Hz).
    pub log_mel_12: [f32; 12],
    /// Estimated speaking rate in syllables per second.
    pub speaking_rate_sps: f32,
}

impl SpeakerFingerprint {
    /// Projects the fingerprint into a unit-L2 16-dimensional acoustic embedding
    /// for cosine speaker similarity verification (`same >= 0.90`, `different < 0.70`).
    pub fn to_embedding(&self) -> [f32; 16] {
        let mut mel = self.log_mel_12;
        let mel_mean = mel.iter().sum::<f32>() / 12.0;
        for v in &mut mel {
            *v -= mel_mean;
        }
        let mel_norm = mel.iter().map(|v| v * v).sum::<f32>().sqrt();
        let mut emb = [0.0f32; 16];
        if mel_norm > 1e-6 {
            let scale = 0.72 / mel_norm;
            for i in 0..12 {
                emb[i] = mel[i] * scale;
            }
        }
        let f0 = self.f0_median_hz.clamp(55.0, 450.0);
        let centroid = self.spectral_centroid_hz.clamp(200.0, 5000.0);
        emb[12] = (f0 / 160.0).ln() * 0.95;
        emb[13] = (centroid / 1350.0).ln() * 0.65;
        emb[14] = ((self.spectral_tilt_db_per_oct + 6.0) / 12.0).clamp(-1.0, 1.0) * 0.25;
        emb[15] = ((self.f0_iqr_hz.max(0.0) + 4.0) / 20.0).ln().clamp(-1.0, 1.0) * 0.15;

        let norm = emb.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 1e-6 {
            let inv = 1.0 / norm;
            for v in &mut emb {
                *v *= inv;
            }
        }
        emb
    }
}

/// Computes cosine similarity in `[-1.0, 1.0]` between two speaker fingerprints.
pub fn speaker_similarity(a: &SpeakerFingerprint, b: &SpeakerFingerprint) -> f32 {
    let ea = a.to_embedding();
    let eb = b.to_embedding();
    let dot: f32 = ea.iter().zip(&eb).map(|(x, y)| x * y).sum();
    dot.clamp(-1.0, 1.0)
}

/// Extracts [`SpeakerFingerprint`] using YIN F0, FFT spectral centroid/tilt,
/// 12-band log-mel, and syllable-envelope speaking rate.
pub fn extract_speaker_fingerprint(samples: &[f32], rate: u32) -> SpeakerFingerprint {
    let audio_16k = if rate == ANALYSIS_RATE {
        samples.to_vec()
    } else {
        resample_polyphase(samples, rate, ANALYSIS_RATE)
    };
    let (f0_median_hz, f0_iqr_hz) = estimate_f0_yin(&audio_16k, ANALYSIS_RATE);
    let (spectral_centroid_hz, spectral_tilt_db_per_oct, log_mel_12) =
        extract_spectral_features(&audio_16k, ANALYSIS_RATE);
    let speaking_rate_sps = estimate_speaking_rate(&audio_16k, ANALYSIS_RATE);

    SpeakerFingerprint {
        f0_median_hz,
        f0_iqr_hz,
        spectral_centroid_hz,
        spectral_tilt_db_per_oct,
        log_mel_12,
        speaking_rate_sps,
    }
}

fn estimate_f0_yin(samples: &[f32], rate: u32) -> (f32, f32) {
    // 2nd-order 800 Hz Butterworth LPF isolates fundamental + low harmonics cleanly.
    let lp = butterworth_lowpass(samples, 800.0, rate as f32);
    let tau_min = (rate / 450).max(16) as usize;
    let tau_max = (rate / 65).min(300) as usize;
    let win = (rate / 50) as usize; // 20 ms correlation window
    let frame = win + tau_max + 2;
    let hop = (rate / 50) as usize;
    if lp.len() < frame {
        return (160.0, 0.0);
    }

    let rms_gate = (rms_level(&lp) * 0.25).max(1e-4);
    let mut cmnd = vec![0.0f32; tau_max + 2];
    let mut pitches = Vec::new();
    let mut pos = 0usize;

    while pos + frame <= lp.len() {
        let seg = &lp[pos..pos + frame];
        if rms_level(&seg[..win]) >= rms_gate {
            cmnd[0] = 1.0;
            let mut running = 0.0f32;
            for tau in 1..=tau_max {
                let mut sum = 0.0f32;
                for j in 0..win {
                    let d = seg[j] - seg[j + tau];
                    sum += d * d;
                }
                running += sum;
                cmnd[tau] = if running > 1e-12 {
                    sum * tau as f32 / running
                } else {
                    1.0
                };
            }
            let mut best_tau = None;
            let mut t = tau_min;
            while t < tau_max {
                if cmnd[t] < 0.18 {
                    while t + 1 < tau_max && cmnd[t + 1] < cmnd[t] {
                        t += 1;
                    }
                    best_tau = Some(t);
                    break;
                }
                t += 1;
            }
            if best_tau.is_none() {
                if let Some((idx, &val)) = cmnd[tau_min..tau_max]
                    .iter()
                    .enumerate()
                    .min_by(|a, b| a.1.total_cmp(b.1))
                {
                    if val < 0.35 {
                        best_tau = Some(tau_min + idx);
                    }
                }
            }
            if let Some(tau) = best_tau {
                let refined = if tau > tau_min && tau + 1 <= tau_max {
                    let (a, b, c) = (cmnd[tau - 1], cmnd[tau], cmnd[tau + 1]);
                    let denom = 2.0 * (a - 2.0 * b + c);
                    if denom.abs() > 1e-9 {
                        tau as f32 + ((a - c) / denom).clamp(-0.5, 0.5)
                    } else {
                        tau as f32
                    }
                } else {
                    tau as f32
                };
                pitches.push(rate as f32 / refined);
            }
        }
        pos += hop;
    }

    if pitches.is_empty() {
        return (160.0, 0.0);
    }
    pitches.sort_by(f32::total_cmp);
    let n = pitches.len();
    let q25 = pitches[(n * 25 / 100).min(n - 1)];
    let q50 = pitches[n / 2];
    let q75 = pitches[(n * 75 / 100).min(n - 1)];
    (q50, (q75 - q25).max(0.0))
}

fn butterworth_lowpass(samples: &[f32], cutoff_hz: f32, sample_rate: f32) -> Vec<f32> {
    let w0 = std::f64::consts::TAU * f64::from(cutoff_hz) / f64::from(sample_rate);
    let cos_w0 = w0.cos();
    let alpha = w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
    let a0 = 1.0 + alpha;
    let (b0, b1, b2) = (
        ((1.0 - cos_w0) * 0.5) / a0,
        (1.0 - cos_w0) / a0,
        ((1.0 - cos_w0) * 0.5) / a0,
    );
    let (a1, a2) = ((-2.0 * cos_w0) / a0, (1.0 - alpha) / a0);
    let (mut z1, mut z2) = (0.0f64, 0.0f64);
    samples
        .iter()
        .map(|&s| {
            let x = f64::from(s);
            let y = b0 * x + z1;
            z1 = b1 * x - a1 * y + z2;
            z2 = b2 * x - a2 * y;
            y as f32
        })
        .collect()
}

fn extract_spectral_features(samples: &[f32], rate: u32) -> (f32, f32, [f32; 12]) {
    const FFT_N: usize = 512;
    const BINS: usize = FFT_N / 2 + 1;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT_N);
    let mut window = [0.0f32; FFT_N];
    for (n, w) in window.iter_mut().enumerate() {
        *w = 0.5 - 0.5 * (TAU * n as f32 / FFT_N as f32).cos();
    }

    let rms_gate = (rms_level(samples) * 0.30).max(1e-4);
    let mut buf = [Complex32::default(); FFT_N];
    let mut psd_acc = [0.0f64; BINS];
    let mut active_frames = 0usize;
    let mut pos = 0usize;
    while pos + FFT_N <= samples.len() {
        let seg = &samples[pos..pos + FFT_N];
        if rms_level(seg) >= rms_gate {
            for i in 0..FFT_N {
                buf[i] = Complex32::new(seg[i] * window[i], 0.0);
            }
            fft.process(&mut buf);
            for k in 0..BINS {
                psd_acc[k] += f64::from(buf[k].norm_sqr());
            }
            active_frames += 1;
        }
        pos += 160;
    }

    let inv = 1.0 / active_frames.max(1) as f64;
    let mean_psd: Vec<f32> = psd_acc.iter().map(|&v| (v * inv) as f32).collect();
    let max_psd = mean_psd[3..245].iter().copied().fold(1e-12f32, f32::max);
    // 35 dB dynamic-range floor aligns clean and denoised-noisy speaker profiles.
    let psd_floor = max_psd * 10.0f32.powf(-3.5);
    let df = rate as f32 / FFT_N as f32;

    let (mut num_c, mut den_c) = (0.0f64, 0.0f64);
    for (k, &p) in mean_psd.iter().enumerate().take(245).skip(3) {
        let mag = f64::from(p.max(psd_floor).sqrt());
        num_c += f64::from(k as f32 * df) * mag;
        den_c += mag;
    }
    let centroid = if den_c > 1e-12 { (num_c / den_c) as f32 } else { 1200.0 };

    let (mut sx, mut sy, mut sxx, mut sxy, mut cnt) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for (k, &p) in mean_psd.iter().enumerate().take(193).skip(4) {
        let x = f64::from((k as f32 * df).log2());
        let y = 10.0 * f64::from(p.max(psd_floor)).log10();
        sx += x;
        sy += y;
        sxx += x * x;
        sxy += x * y;
        cnt += 1.0;
    }
    let denom = cnt * sxx - sx * sx;
    let tilt = if denom.abs() > 1e-9 { ((cnt * sxy - sx * sy) / denom) as f32 } else { -6.0 };

    let hz_to_mel = |hz: f32| 1127.0 * (1.0 + hz / 700.0).ln();
    let (m_lo, m_hi) = (hz_to_mel(80.0), hz_to_mel(7600.0));
    let mut pts = [0.0f32; 14];
    for (i, slot) in pts.iter_mut().enumerate() {
        *slot = m_lo + (m_hi - m_lo) * i as f32 / 13.0;
    }
    let mut bands = [0.0f32; 12];
    let mut max_band = 1e-12f32;
    for b in 0..12 {
        let (l, c, r) = (pts[b], pts[b + 1], pts[b + 2]);
        let mut e = 0.0f32;
        for (k, &p) in mean_psd.iter().enumerate().skip(2) {
            let m = hz_to_mel(k as f32 * df);
            let w = ((m - l) / (c - l)).min((r - m) / (r - c)).max(0.0);
            e += w * p;
        }
        bands[b] = e;
        max_band = max_band.max(e);
    }
    let band_floor = max_band * 10.0f32.powf(-3.5);
    let mut log_mel = [0.0f32; 12];
    for b in 0..12 {
        log_mel[b] = bands[b].max(band_floor).ln();
    }
    let mean = log_mel.iter().sum::<f32>() / 12.0;
    for v in &mut log_mel {
        *v -= mean;
    }
    (centroid, tilt, log_mel)
}

fn estimate_speaking_rate(samples: &[f32], rate: u32) -> f32 {
    let hop = (rate / 100) as usize;
    let frame = (rate / 50) as usize;
    if samples.len() < frame * 4 {
        return 0.0;
    }
    let mut env = Vec::with_capacity(samples.len() / hop);
    let mut pos = 0usize;
    while pos + frame <= samples.len() {
        env.push(rms_level(&samples[pos..pos + frame]));
        pos += hop;
    }
    let mut smooth = vec![0.0f32; env.len()];
    for i in 0..env.len() {
        let (lo, hi) = (i.saturating_sub(2), (i + 3).min(env.len()));
        smooth[i] = env[lo..hi].iter().sum::<f32>() / (hi - lo) as f32;
    }
    let max_e = smooth.iter().copied().fold(0.0f32, f32::max);
    if max_e < 1e-5 {
        return 0.0;
    }
    let min_height = max_e * 0.28;
    let mut peaks = 0usize;
    let mut last_peak: Option<usize> = None;
    for i in 1..smooth.len().saturating_sub(1) {
        if smooth[i] >= min_height && smooth[i] >= smooth[i - 1] && smooth[i] > smooth[i + 1] {
            if last_peak.is_none_or(|p| i - p >= 12) {
                peaks += 1;
                last_peak = Some(i);
            }
        }
    }
    peaks as f32 / (samples.len() as f32 / rate as f32).max(0.5)
}
