//! Automated pure-Rust speaker reference audio preprocessor for zero-shot voice cloning.
//!
//! Prepares mono/stereo PCM16 LE, f32, or WAV recordings (`8–48 kHz`) into canonical
//! `48 kHz` (`LuxTTS`, Apache-2.0) and `24 kHz` (`Qwen3-TTS`, Apache-2.0) studio WAVs
//! with conditional `SpectralDenoiser` (Balanced), silence trimming, best-6s auto-crop,
//! `-18 dBFS` RMS / `<= -1 dBFS` $C^1$ peak-safe normalization, and speaker fingerprinting.

use std::f32::consts::PI;

use anyhow::{bail, Context, Result};

use crate::denoise::{DenoiseMode, SpectralDenoiser, DENOISE_HOP};

pub use super::fingerprint::{
    extract_speaker_fingerprint, speaker_similarity, SpeakerFingerprint,
};

pub const LUXTTS_SAMPLE_RATE: u32 = 48_000;
pub const QWEN3_TTS_SAMPLE_RATE: u32 = 24_000;
const ANALYSIS_RATE: u32 = crate::RATE;
pub const MIN_INPUT_SAMPLE_RATE: u32 = 8_000;
pub const MAX_INPUT_SAMPLE_RATE: u32 = 48_000;
pub const DENOISE_TRIGGER_DBFS: f32 = -42.0;
pub const MIN_ACTIVE_SPEECH_SECS: f32 = 2.5;
pub const OPTIMAL_MIN_SECS: f32 = 3.0;
pub const OPTIMAL_MAX_SECS: f32 = 10.0;
pub const AUTO_CROP_TRIGGER_SECS: f32 = 12.0;
pub const AUTO_CROP_WINDOW_SECS: f32 = 6.0;
pub const MIN_SPEECH_SNR_DB: f32 = 12.0;
pub const MAX_CLIPPING_RATIO: f32 = 0.01;
pub const MIN_NON_SILENT_RMS: f32 = 1e-3;
pub const TARGET_RMS_DBFS: f32 = -18.0;
pub const TRUE_PEAK_CEILING_DBFS: f32 = -1.0;
pub const EDGE_FADE_MS: f32 = 50.0;
const CLIP_SAMPLE_THRESHOLD: f32 = 0.99;

/// Studio-prepared dual-rate voice clone reference clip and quality diagnostics.
#[derive(Clone, Debug)]
pub struct PreparedReference {
    pub samples_48k: Vec<f32>,
    pub samples_24k: Vec<f32>,
    pub duration_secs: f32,
    pub active_speech_secs: f32,
    pub pre_noise_floor_db: f32,
    pub pre_snr_db: f32,
    pub post_snr_db: f32,
    pub snr_gain_db: f32,
    pub denoised: bool,
    pub auto_cropped: bool,
    pub clipping_ratio: f32,
    pub rms_dbfs: f32,
    pub true_peak_dbfs: f32,
    pub fingerprint: SpeakerFingerprint,
}

/// Preprocesses raw WAV bytes (PCM16, PCM24, or IEEE float32; mono/stereo; 8–48 kHz).
pub fn preprocess_wav(wav_bytes: &[u8]) -> Result<PreparedReference> {
    let (mono, rate, clip) = decode_wav_with_clip_ratio(wav_bytes)?;
    preprocess_mono_with_clip(&mono, rate, clip)
}

/// Preprocesses interleaved PCM16 LE bytes (mono/stereo, 8–48 kHz).
pub fn preprocess_pcm16_le(pcm16_le: &[u8], sample_rate: u32, channels: u16) -> Result<PreparedReference> {
    let (mono, clip) = decode_pcm16_le_mono(pcm16_le, channels)?;
    preprocess_mono_with_clip(&mono, sample_rate, clip)
}

/// Preprocesses interleaved `f32` PCM samples (mono/stereo, 8–48 kHz).
pub fn preprocess_pcm_f32(samples: &[f32], sample_rate: u32, channels: u16) -> Result<PreparedReference> {
    let (mono, clip) = downmix_f32_mono(samples, channels)?;
    preprocess_mono_with_clip(&mono, sample_rate, clip)
}

fn preprocess_mono_with_clip(mono: &[f32], sample_rate: u32, clipping_ratio: f32) -> Result<PreparedReference> {
    if !(MIN_INPUT_SAMPLE_RATE..=MAX_INPUT_SAMPLE_RATE).contains(&sample_rate) {
        bail!("reference sample rate must be in {MIN_INPUT_SAMPLE_RATE}..={MAX_INPUT_SAMPLE_RATE} Hz, got {sample_rate} Hz");
    }
    if mono.is_empty() {
        bail!("reference audio is empty");
    }
    if clipping_ratio >= MAX_CLIPPING_RATIO {
        bail!("reference audio failed clipping gate: {:.2}% clipped (limit < {:.1}%)", clipping_ratio * 100.0, MAX_CLIPPING_RATIO * 100.0);
    }
    let raw_rms = rms_level(mono);
    if raw_rms < MIN_NON_SILENT_RMS {
        bail!("reference audio is silent or too quiet ({:.1} dBFS)", linear_to_dbfs(raw_rms));
    }

    let analysis_pre = if sample_rate == ANALYSIS_RATE {
        mono.to_vec()
    } else {
        resample_polyphase(mono, sample_rate, ANALYSIS_RATE)
    };
    let (pre_noise_floor_db, pre_snr_db) = estimate_noise_and_snr(&analysis_pre, ANALYSIS_RATE);

    let (working, working_rate, denoised, analysis_post) = if pre_noise_floor_db > DENOISE_TRIGGER_DBFS {
        let cleaned_16k = run_balanced_denoiser(&analysis_pre);
        (cleaned_16k.clone(), ANALYSIS_RATE, true, cleaned_16k)
    } else {
        (mono.to_vec(), sample_rate, false, analysis_pre)
    };

    let (_post_noise_db, mut post_snr_db) = if denoised {
        estimate_noise_and_snr(&analysis_post, ANALYSIS_RATE)
    } else {
        (pre_noise_floor_db, pre_snr_db)
    };
    let snr_gain_db = if denoised { (post_snr_db - pre_snr_db).max(0.0) } else { 0.0 };
    if post_snr_db < MIN_SPEECH_SNR_DB {
        bail!("reference audio failed SNR gate: {post_snr_db:.1} dB < {MIN_SPEECH_SNR_DB:.1} dB");
    }

    let (trim_start, trim_end, trimmed_active_secs) = trim_silence_bounds(&working, working_rate)?;
    let trimmed = &working[trim_start..trim_end];
    let trimmed_secs = trimmed.len() as f32 / working_rate as f32;
    if trimmed_active_secs < MIN_ACTIVE_SPEECH_SECS || trimmed_secs < MIN_ACTIVE_SPEECH_SECS {
        bail!("reference audio active speech too short: {trimmed_active_secs:.2} s active / {trimmed_secs:.2} s trimmed (min {MIN_ACTIVE_SPEECH_SECS:.1} s)");
    }

    let (selected, active_speech_secs, auto_cropped) = if trimmed_secs > AUTO_CROP_TRIGGER_SECS {
        let (ws, we, win_active, win_snr) = select_best_window(trimmed, working_rate, AUTO_CROP_WINDOW_SECS);
        post_snr_db = post_snr_db.max(win_snr);
        (&trimmed[ws..we], win_active, true)
    } else {
        (trimmed, trimmed_active_secs, false)
    };
    if active_speech_secs < MIN_ACTIVE_SPEECH_SECS {
        bail!("selected window active speech too short: {active_speech_secs:.2} s (min {MIN_ACTIVE_SPEECH_SECS:.1} s)");
    }

    let mut samples_48k = resample_polyphase(selected, working_rate, LUXTTS_SAMPLE_RATE);
    apply_edge_fades(&mut samples_48k, LUXTTS_SAMPLE_RATE, EDGE_FADE_MS);
    let (rms_dbfs, true_peak_dbfs) = normalize_loudness_c1(&mut samples_48k);

    let mut samples_24k = resample_polyphase(selected, working_rate, QWEN3_TTS_SAMPLE_RATE);
    apply_edge_fades(&mut samples_24k, QWEN3_TTS_SAMPLE_RATE, EDGE_FADE_MS);
    normalize_loudness_c1(&mut samples_24k);

    let mut analysis_final = if working_rate == ANALYSIS_RATE {
        selected.to_vec()
    } else {
        resample_polyphase(selected, working_rate, ANALYSIS_RATE)
    };
    apply_edge_fades(&mut analysis_final, ANALYSIS_RATE, EDGE_FADE_MS);
    let fingerprint = extract_speaker_fingerprint(&analysis_final, ANALYSIS_RATE);
    let duration_secs = samples_48k.len() as f32 / LUXTTS_SAMPLE_RATE as f32;

    Ok(PreparedReference {
        samples_48k,
        samples_24k,
        duration_secs,
        active_speech_secs,
        pre_noise_floor_db,
        pre_snr_db,
        post_snr_db,
        snr_gain_db,
        denoised,
        auto_cropped,
        clipping_ratio,
        rms_dbfs,
        true_peak_dbfs,
        fingerprint,
    })
}

/// Decodes RIFF/WAVE bytes (PCM16, PCM24, IEEE float32; mono/multi-channel) into mono `f32`,
/// measuring the raw per-channel peak clipping fraction before downmixing.
pub fn decode_wav_with_clip_ratio(bytes: &[u8]) -> Result<(Vec<f32>, u32, f32)> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("not a valid RIFF/WAVE file");
    }
    let (mut pos, mut rate, mut channels, mut bits, mut format) = (12usize, 0u32, 1u16, 16u16, 1u16);
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let (start, end) = (pos + 8, (pos + 8).saturating_add(size).min(bytes.len()));
        if id == b"fmt " && end - start >= 16 {
            format = u16::from_le_bytes(bytes[start..start + 2].try_into().unwrap());
            channels = u16::from_le_bytes(bytes[start + 2..start + 4].try_into().unwrap());
            rate = u32::from_le_bytes(bytes[start + 4..start + 8].try_into().unwrap());
            bits = u16::from_le_bytes(bytes[start + 14..start + 16].try_into().unwrap());
        } else if id == b"data" {
            data = Some(&bytes[start..end]);
            break;
        }
        pos = end + (size % 2);
    }
    let data = data.context("WAV file missing `data` chunk")?;
    if rate == 0 || !(1..=8).contains(&channels) {
        bail!("invalid WAV fmt header: rate={rate} channels={channels}");
    }
    let (mono, clip) = match (format, bits) {
        (1, 16) => decode_pcm16_le_mono(data, channels)?,
        (1, 24) => decode_interleaved_bytes(data, channels, 3, |c| {
            let raw = ((i32::from(c[2] as i8)) << 16) | (i32::from(c[1]) << 8) | i32::from(c[0]);
            Ok(raw as f32 / 8_388_608.0)
        })?,
        (3, 32) => decode_interleaved_bytes(data, channels, 4, |c| {
            let s = f32::from_le_bytes(c.try_into().unwrap());
            if !s.is_finite() { bail!("WAV contains non-finite float32 sample"); }
            Ok(s)
        })?,
        _ => bail!("unsupported WAV encoding format={format} bits={bits}"),
    };
    Ok((mono, rate, clip))
}

fn decode_pcm16_le_mono(bytes: &[u8], channels: u16) -> Result<(Vec<f32>, f32)> {
    decode_interleaved_bytes(bytes, channels, 2, |c| {
        Ok(f32::from(i16::from_le_bytes(c.try_into().unwrap())) / 32768.0)
    })
}

fn decode_interleaved_bytes<F: Fn(&[u8]) -> Result<f32>>(
    bytes: &[u8],
    channels: u16,
    bps: usize,
    decode: F,
) -> Result<(Vec<f32>, f32)> {
    if !(1..=8).contains(&channels) {
        bail!("unsupported channel count: {channels}");
    }
    let (ch, stride) = (usize::from(channels), bps * usize::from(channels));
    if bytes.is_empty() || bytes.len() % stride != 0 {
        bail!("invalid PCM buffer length {} for {channels}ch x {bps}B", bytes.len());
    }
    let inv_ch = 1.0 / ch as f32;
    let mut mono = Vec::with_capacity(bytes.len() / stride);
    let (mut clipped, mut total) = (0usize, 0usize);
    for frame in bytes.chunks_exact(stride) {
        let mut sum = 0.0f32;
        for c in frame.chunks_exact(bps) {
            let s = decode(c)?;
            if s.abs() >= CLIP_SAMPLE_THRESHOLD { clipped += 1; }
            total += 1;
            sum += s;
        }
        mono.push(sum * inv_ch);
    }
    Ok((mono, clipped as f32 / total.max(1) as f32))
}

fn downmix_f32_mono(samples: &[f32], channels: u16) -> Result<(Vec<f32>, f32)> {
    if !(1..=8).contains(&channels) {
        bail!("unsupported f32 channel count: {channels}");
    }
    let ch = usize::from(channels);
    if samples.is_empty() || samples.len() % ch != 0 {
        bail!("invalid f32 PCM length {} for {channels}ch", samples.len());
    }
    let inv_ch = 1.0 / ch as f32;
    let mut mono = Vec::with_capacity(samples.len() / ch);
    let mut clipped = 0usize;
    for frame in samples.chunks_exact(ch) {
        let mut sum = 0.0f32;
        for &s in frame {
            if !s.is_finite() { bail!("PCM input contains non-finite sample"); }
            if s.abs() >= CLIP_SAMPLE_THRESHOLD { clipped += 1; }
            sum += s;
        }
        mono.push(sum * inv_ch);
    }
    Ok((mono, clipped as f32 / samples.len().max(1) as f32))
}

fn run_balanced_denoiser(audio_16k: &[f32]) -> Vec<f32> {
    // Prime Welch noise-PSD init with the quietest 160 ms noise segment from the clip.
    let win = 2560usize.min(audio_16k.len());
    let (mut best_start, mut best_e, mut pos) = (0usize, f64::MAX, 0usize);
    while win > 0 && pos + win <= audio_16k.len() {
        let e: f64 = audio_16k[pos..pos + win].iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        if e < best_e { best_e = e; best_start = pos; }
        pos += 320;
    }
    let pre_roll = &audio_16k[best_start..best_start + win];
    let mut denoiser = SpectralDenoiser::new(DenoiseMode::Balanced);
    let mut out = denoiser.process(pre_roll);
    out.extend(denoiser.process(audio_16k));
    out.extend(denoiser.flush());
    let skip = (pre_roll.len() + DENOISE_HOP).min(out.len());
    let end = (skip + audio_16k.len()).min(out.len());
    let mut aligned = out[skip..end].to_vec();
    aligned.resize(audio_16k.len(), 0.0);
    aligned
}

/// Estimates background noise floor (dBFS) and active speech SNR (dB).
pub fn estimate_noise_and_snr(samples: &[f32], rate: u32) -> (f32, f32) {
    let (frame, hop) = (((rate / 50) as usize).max(64), ((rate / 100) as usize).max(32));
    if samples.len() < frame {
        let p = samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32;
        return (10.0 * p.max(1e-12).log10(), 0.0);
    }
    let mut powers = Vec::with_capacity(samples.len() / hop);
    let mut pos = 0usize;
    while pos + frame <= samples.len() {
        powers.push(samples[pos..pos + frame].iter().map(|s| s * s).sum::<f32>() / frame as f32);
        pos += hop;
    }
    let mut sorted = powers.clone();
    sorted.sort_by(f32::total_cmp);
    let n = sorted.len();
    let (noise_power, p90) = (sorted[(n * 10 / 100).min(n - 1)], sorted[(n * 90 / 100).min(n - 1)]);
    let noise_db = (10.0 * noise_power.max(1e-12).log10()).max(-120.0);
    let active_thresh = noise_power + 0.20 * (p90 - noise_power).max(0.0);
    let (mut act_sum, mut act_cnt) = (0.0f64, 0usize);
    for &p in &powers {
        if p >= active_thresh && p > 1e-10 { act_sum += f64::from(p); act_cnt += 1; }
    }
    if act_cnt == 0 {
        return (noise_db, -20.0);
    }
    let speech_power = ((act_sum / act_cnt as f64) as f32 - noise_power).max(0.0);
    let snr_db = if noise_power <= 1e-11 && speech_power > 1e-8 {
        60.0
    } else if speech_power <= 1e-12 {
        -20.0
    } else {
        (10.0 * (speech_power / noise_power.max(1e-12)).log10()).clamp(-20.0, 60.0)
    };
    (noise_db, snr_db)
}

fn frame_speech_activity(samples: &[f32], rate: u32) -> (Vec<bool>, usize) {
    let (frame, hop) = (((rate / 50) as usize).max(64), ((rate / 100) as usize).max(32));
    if samples.len() < frame {
        return (Vec::new(), hop);
    }
    let (mut rms, mut zcr_hz, mut pos) = (Vec::with_capacity(samples.len() / hop), Vec::with_capacity(samples.len() / hop), 0usize);
    let zcr_scale = rate as f32 / (2.0 * (frame - 1) as f32);
    while pos + frame <= samples.len() {
        let slice = &samples[pos..pos + frame];
        let (mut e, mut cross) = (0.0f32, 0usize);
        for i in 0..frame {
            e += slice[i] * slice[i];
            if i > 0 && (slice[i] >= 0.0) != (slice[i - 1] >= 0.0) { cross += 1; }
        }
        rms.push((e / frame as f32).sqrt());
        zcr_hz.push(cross as f32 * zcr_scale);
        pos += hop;
    }
    let mut sorted = rms.clone();
    sorted.sort_by(f32::total_cmp);
    let n = sorted.len();
    let (noise_rms, peak_rms) = (sorted[(n * 10 / 100).min(n - 1)], sorted[(n * 95 / 100).min(n - 1)]);
    let thresh = (noise_rms * 2.5).max(peak_rms * 0.08).max(MIN_NON_SILENT_RMS).min(peak_rms * 0.55);
    let active = rms.iter().zip(&zcr_hz).map(|(&r, &hz)| r >= thresh && (50.0..=5_500.0).contains(&hz)).collect();
    (active, hop)
}

fn bridged_active_secs(active: &[bool], hop: usize, rate: u32) -> f32 {
    if active.is_empty() { return 0.0; }
    // Bridge natural inter-word / breath pauses up to 600 ms, excluding multi-second dead air.
    let max_gap = ((0.60 * rate as f32) / hop as f32).round() as usize;
    let mut bridged = active.to_vec();
    let mut i = 0usize;
    while i < bridged.len() {
        if bridged[i] {
            let mut j = i + 1;
            while j < bridged.len() && !bridged[j] { j += 1; }
            if j < bridged.len() && (j - i - 1) <= max_gap { bridged[i + 1..j].fill(true); }
            i = j;
        } else {
            i += 1;
        }
    }
    (bridged.iter().filter(|&&b| b).count() * hop) as f32 / rate as f32
}

fn trim_silence_bounds(samples: &[f32], rate: u32) -> Result<(usize, usize, f32)> {
    let (active, hop) = frame_speech_activity(samples, rate);
    if active.len() < 3 {
        bail!("reference audio too short to detect speech bounds");
    }
    let first = active.windows(3).position(|w| w[0] && w[1] && w[2])
        .or_else(|| active.iter().position(|&b| b))
        .context("no active speech detected in reference audio")?;
    let last = active.windows(3).rposition(|w| w[0] && w[1] && w[2]).map(|i| i + 2)
        .or_else(|| active.iter().rposition(|&b| b))
        .unwrap_or(first);
    let pad = ((EDGE_FADE_MS * 0.001) * rate as f32).round() as usize;
    let start = (first * hop).saturating_sub(pad);
    let end = (((last + 2) * hop) + pad).min(samples.len());
    Ok((start, end, bridged_active_secs(&active[first..=last], hop, rate)))
}

fn select_best_window(samples: &[f32], rate: u32, window_secs: f32) -> (usize, usize, f32, f32) {
    let win_len = ((window_secs * rate as f32).round() as usize).min(samples.len());
    let step = ((0.25 * rate as f32).round() as usize).max(1);
    let (mut best_start, mut best_active, mut best_snr, mut best_score) = (0usize, 0.0f32, 0.0f32, f32::NEG_INFINITY);
    let mut pos = 0usize;
    while pos + win_len <= samples.len() {
        let slice = &samples[pos..pos + win_len];
        let (_n, snr) = estimate_noise_and_snr(slice, rate);
        let (act, hop) = frame_speech_activity(slice, rate);
        let act_secs = bridged_active_secs(&act, hop, rate);
        let peak_pen = slice.iter().filter(|s| s.abs() >= CLIP_SAMPLE_THRESHOLD).count() as f32 / win_len as f32;
        let score = snr + 12.0 * (act_secs / window_secs) + if act_secs >= OPTIMAL_MIN_SECS { 15.0 } else { -20.0 } - 100.0 * peak_pen;
        if score > best_score {
            best_score = score; best_start = pos; best_active = act_secs; best_snr = snr;
        }
        pos += step;
    }
    (best_start, best_start + win_len, best_active, best_snr)
}

fn apply_edge_fades(samples: &mut [f32], rate: u32, fade_ms: f32) {
    let n = (((fade_ms * 0.001) * rate as f32).round() as usize).min(samples.len() / 2);
    for i in 0..n {
        let w = 0.5 * (1.0 - (PI * i as f32 / n as f32).cos());
        samples[i] *= w;
        let tail = samples.len() - 1 - i;
        samples[tail] *= w;
    }
}

#[inline]
fn c1_soft_limit(x: f32, knee: f32, ceiling: f32) -> f32 {
    let ax = x.abs();
    if ax <= knee { x } else {
        let h = (ceiling - knee).max(1e-5);
        x.signum() * (knee + h * ((ax - knee) / h).tanh())
    }
}

/// Computes 4x Catmull-Rom oversampled inter-sample true peak (linear amplitude).
pub fn true_peak_linear(samples: &[f32]) -> f32 {
    let n = samples.len();
    let mut peak = 0.0f32;
    for i in 0..n {
        let y1 = samples[i];
        let ay1 = y1.abs();
        if ay1 > peak { peak = ay1; }
        if i + 1 < n {
            let y2 = samples[i + 1];
            // Skip cubic sub-samples when local envelope cannot exceed current peak.
            if ay1.max(y2.abs()) > 0.65 * peak.max(0.25) {
                let (y0, y3) = (samples[i.saturating_sub(1)], samples[(i + 2).min(n - 1)]);
                for &t in &[0.25f32, 0.50, 0.75] {
                    let (t2, t3) = (t * t, t * t * t);
                    let v = 0.5 * ((2.0 * y1) + (-y0 + y2) * t + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2 + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3);
                    peak = peak.max(v.abs());
                }
            }
        }
    }
    peak
}

/// Normalizes audio to `-18.0 dBFS` RMS with a $C^1$ peak-safe limiter (`<= -1.0 dBFS` true peak).
pub fn normalize_loudness_c1(samples: &mut [f32]) -> (f32, f32) {
    let init_rms = rms_level(samples);
    if init_rms < 1e-7 { return (-120.0, -120.0); }
    let target_rms = 10.0f32.powf(TARGET_RMS_DBFS / 20.0);
    let max_tp = 10.0f32.powf(TRUE_PEAK_CEILING_DBFS / 20.0);
    let ceiling = 10.0f32.powf((TRUE_PEAK_CEILING_DBFS - 0.08) / 20.0);
    let orig = samples.to_vec();
    let mut gain = (target_rms / init_rms).clamp(0.02, 64.0);
    for _ in 0..5 {
        for (dst, &src) in samples.iter_mut().zip(&orig) {
            *dst = c1_soft_limit(src * gain, 0.72, ceiling);
        }
        let cur_rms = rms_level(samples);
        if (20.0 * (cur_rms / target_rms).max(1e-6).log10()).abs() < 0.04 { break; }
        gain = (gain * (target_rms / cur_rms.max(1e-7))).clamp(0.02, 64.0);
    }
    let tp = true_peak_linear(samples);
    if tp > max_tp {
        let trim = (max_tp * 0.995) / tp;
        for s in samples.iter_mut() { *s *= trim; }
    }
    (linear_to_dbfs(rms_level(samples)), linear_to_dbfs(true_peak_linear(samples)))
}

/// Fast continuous-phase polyphase windowed-sinc resampler supporting arbitrary `from -> to` rates.
pub fn resample_polyphase(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() { return input.to_vec(); }
    const PHASES: usize = 128;
    let ratio = f64::from(to) / f64::from(from);
    let cutoff = ratio.min(1.0);
    let half = (6.0 / cutoff).ceil() as usize;
    let taps = 2 * half;
    let mut table = vec![0.0f32; (PHASES + 1) * taps];
    for p in 0..=PHASES {
        let frac = p as f64 / PHASES as f64;
        let row = &mut table[p * taps..(p + 1) * taps];
        let mut sum = 0.0f64;
        for (k, slot) in row.iter_mut().enumerate() {
            let x = (k as f64 - (half as f64 - 1.0)) - frac;
            let sinc = if x.abs() < 1e-12 { 1.0 } else { let a = std::f64::consts::PI * x * cutoff; a.sin() / a };
            let win = if x.abs() >= half as f64 { 0.0 } else { 0.5 + 0.5 * (std::f64::consts::PI * x / half as f64).cos() };
            let w = sinc * win * cutoff;
            *slot = w as f32;
            sum += w;
        }
        if sum.abs() > 1e-9 {
            let inv = (1.0 / sum) as f32;
            for slot in row.iter_mut() { *slot *= inv; }
        }
    }
    let out_len = ((input.len() as f64) * ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    let (inv_ratio, in_len, max_idx, half_i) = (1.0 / ratio, input.len(), (input.len() - 1) as isize, half as isize);
    for m in 0..out_len {
        let pos = m as f64 * inv_ratio;
        let i0 = pos.floor() as isize;
        let pf = (pos - i0 as f64) * PHASES as f64;
        let p0 = (pf as usize).min(PHASES - 1);
        let alpha = (pf - p0 as f64) as f32;
        let (r0, r1) = (&table[p0 * taps..(p0 + 1) * taps], &table[(p0 + 1) * taps..(p0 + 2) * taps]);
        let base = i0 - (half_i - 1);
        let mut acc = 0.0f32;
        if base >= 0 && (base as usize + taps) <= in_len {
            let src = &input[base as usize..base as usize + taps];
            for k in 0..taps { acc += src[k] * (r0[k] + alpha * (r1[k] - r0[k])); }
        } else {
            for k in 0..taps {
                let idx = (base + k as isize).clamp(0, max_idx) as usize;
                acc += input[idx] * (r0[k] + alpha * (r1[k] - r0[k]));
            }
        }
        out.push(acc);
    }
    out
}

pub fn rms_level(samples: &[f32]) -> f32 {
    if samples.is_empty() { 0.0 } else { (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt() }
}

pub fn linear_to_dbfs(amp: f32) -> f32 {
    (20.0 * amp.max(1e-6).log10()).max(-120.0)
}
