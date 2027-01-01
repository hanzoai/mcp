//! Pure-Rust Voice DSP & Engine Benchmark Suite.
//!
//! Run with:
//! `cargo test --offline --manifest-path rust/Cargo.toml -p hanzo-voice bench_tests -- --nocapture`

use std::{
    f32::consts::TAU,
    fs,
    path::PathBuf,
    time::Instant,
};

use crate::{
    denoise::{high_pass_rumble, DenoiseMode, SpectralDenoiser, DENOISE_HOP, RUMBLE_HP_HZ},
    echo::{NlmsAec, NlmsConfig, BLOCK},
    hear::wav_pcm16,
    say::{
        luxtts::{resample_speech, LUXTTS_FRAME_SAMPLES, LUXTTS_SPEAKER_DIM},
        LuxTts, LuxTtsConfig, Manner, Mouth, MouthConfig, MouthKind, VoicePrompt,
        LUXTTS_DEFAULT_STEPS, LUXTTS_LICENSE, LUXTTS_METADATA, LUXTTS_RATE,
    },
    turn::FRAME,
    vad::Vad,
    Language, RATE,
};

const SR: f32 = RATE as f32;

/// Deterministic PRNG (xorshift32) returning uniform samples in `[-1.0, 1.0]`.
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Rng(seed | 1)
    }

    fn next_unit(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

/// Synthesizes deterministic multi-formant voiced speech with natural syllable cadence.
fn synthetic_speech(len: usize, f0_base: f32, formants: [f32; 3], phase_seed: f32) -> Vec<f32> {
    let mut out = vec![0.0f32; len];
    let mut phase_f0 = phase_seed;
    let mut phase_f = [phase_seed * 1.3, phase_seed * 2.1, phase_seed * 3.7];
    for (i, dst) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        // Natural conversational syllable cadence (~2.2 syllables/s with inter-word pauses).
        let syl = (TAU * 1.5 * t).sin();
        let phrase = (TAU * 0.45 * t + 0.3).sin();
        let env = if syl > 0.0 && phrase > -0.35 {
            syl.powf(0.65)
        } else {
            0.0
        };
        let f0 = f0_base * (1.0 + 0.04 * (TAU * 0.8 * t).sin());
        phase_f0 += TAU * f0 / SR;
        let glottal = 0.42 * phase_f0.sin()
            + 0.28 * (2.0 * phase_f0).sin()
            + 0.16 * (3.0 * phase_f0).sin();

        let mut formant_sum = 0.0f32;
        let weights = [0.58f32, 0.34, 0.20];
        for k in 0..3 {
            let fk = formants[k] * (1.0 + 0.025 * (TAU * (0.6 + 0.3 * k as f32) * t).cos());
            phase_f[k] += TAU * fk / SR;
            formant_sum += weights[k] * phase_f[k].sin();
        }
        let voiced = 0.35 * glottal + 0.65 * formant_sum;
        *dst = 0.28 * env * voiced;
    }
    out
}

/// Synthesizes realistic broadband pink + white airflow noise plus 120 Hz & 240 Hz
/// tonal laptop/DGX fan hum and 35 Hz chassis rumble.
fn synthetic_fan_noise(len: usize, seed: u32) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    // Paul Kellet 3-pole pink noise shaping filter state.
    let (mut b0, mut b1, mut b2) = (0.0f32, 0.0f32, 0.0f32);
    let mut out = vec![0.0f32; len];
    for (i, dst) in out.iter_mut().enumerate() {
        let w = rng.next_unit();
        b0 = 0.99765 * b0 + w * 0.0990460;
        b1 = 0.96300 * b1 + w * 0.2965164;
        b2 = 0.57000 * b2 + w * 1.0526913;
        // Realistic fan acoustics: broadband turbulent pink+white airflow across
        // 80 Hz..8 kHz, tonal 120 Hz + 240 Hz blade/motor hum, and 35 Hz chassis rumble.
        let pink = (b0 + b1 + b2 + w * 0.1848) * 0.12;
        let white = w * 0.48;
        let t = i as f32 / SR;
        let tonal_120 = 0.22 * (TAU * 120.0 * t + 0.3).sin();
        let tonal_240 = 0.14 * (TAU * 240.0 * t + 1.1).sin();
        let rumble_35 = 0.18 * (TAU * 35.0 * t).sin();
        *dst = pink + white + tonal_120 + tonal_240 + rumble_35;
    }
    out
}

fn power(xs: &[f32]) -> f32 {
    xs.iter().map(|v| v * v).sum::<f32>() / xs.len().max(1) as f32
}

fn pearson_corr(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let ma = a[..n].iter().sum::<f32>() / n as f32;
    let mb = b[..n].iter().sum::<f32>() / n as f32;
    let (mut num, mut da, mut db) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..n {
        let xa = f64::from(a[i] - ma);
        let xb = f64::from(b[i] - mb);
        num += xa * xb;
        da += xa * xa;
        db += xb * xb;
    }
    if da <= 1e-18 || db <= 1e-18 {
        return 0.0;
    }
    (num / (da.sqrt() * db.sqrt())) as f32
}

fn snr_db(clean: &[f32], estimate: &[f32]) -> f32 {
    let n = clean.len().min(estimate.len());
    let sig_p: f64 = clean[..n].iter().map(|&v| f64::from(v * v)).sum::<f64>() / n.max(1) as f64;
    let err_p: f64 = clean[..n]
        .iter()
        .zip(&estimate[..n])
        .map(|(&c, &e)| {
            let d = f64::from(e - c);
            d * d
        })
        .sum::<f64>()
        / n.max(1) as f64;
    (10.0 * (sig_p / err_p.max(1e-12)).log10()) as f32
}

/// Aligns `estimate` to `clean` around the known STFT algorithmic latency (`DENOISE_HOP`).
fn align_best<'a>(clean: &[f32], estimate: &'a [f32]) -> (usize, &'a [f32]) {
    let mut best_lag = DENOISE_HOP;
    let mut best_corr = f32::NEG_INFINITY;
    let lo = DENOISE_HOP.saturating_sub(6);
    let hi = (DENOISE_HOP + 6).min(estimate.len().saturating_sub(1));
    for lag in lo..=hi {
        let len = clean.len().min(estimate.len() - lag);
        let c = pearson_corr(&clean[..len], &estimate[lag..lag + len]);
        if c > best_corr {
            best_corr = c;
            best_lag = lag;
        }
    }
    (best_lag, &estimate[best_lag..])
}

#[test]
fn bench_spectral_denoiser_fan_noise_snr_and_correlation() {
    let lead_in = 16_000; // 1.0 s stationary fan floor before speech starts
    let speech_len = 16_000 * 3; // 3.0 s speech
    let total = lead_in + speech_len;

    let mut clean = vec![0.0f32; total];
    let voiced = synthetic_speech(speech_len, 195.0, [620.0, 1650.0, 2850.0], 0.4);
    clean[lead_in..].copy_from_slice(&voiced);

    let mut noise = synthetic_fan_noise(total, 0x507a_f411);
    // Calibrate noise power so input SNR during the speech region is EXACTLY 5.0 dB.
    let p_speech = power(&clean[lead_in..]);
    let p_noise_raw = power(&noise[lead_in..]);
    let target_noise_power = p_speech / 10.0f32.powf(5.0 / 10.0);
    let noise_scale = (target_noise_power / p_noise_raw).sqrt();
    for s in &mut noise {
        *s *= noise_scale;
    }

    let noisy: Vec<f32> = clean.iter().zip(&noise).map(|(s, n)| s + n).collect();
    let input_snr = snr_db(&clean[lead_in..], &noisy[lead_in..]);
    assert!(
        (input_snr - 5.0).abs() < 0.05,
        "input SNR calibration drift: {input_snr:.2} dB"
    );

    // Run Balanced (default) and Aggressive modes hop-by-hop with zero allocations per hop.
    let run_mode = |mode: DenoiseMode| {
        let mut den = SpectralDenoiser::new(mode);
        let mut out = vec![0.0f32; total];
        let mut hop_in = [0.0f32; DENOISE_HOP];
        let mut hop_out = [0.0f32; DENOISE_HOP];
        for h in 0..(total / DENOISE_HOP) {
            let s = h * DENOISE_HOP;
            hop_in.copy_from_slice(&noisy[s..s + DENOISE_HOP]);
            den.process_hop(&hop_in, &mut hop_out);
            out[s..s + DENOISE_HOP].copy_from_slice(&hop_out);
        }
        out
    };

    let balanced = run_mode(DenoiseMode::Balanced);
    let aggressive = run_mode(DenoiseMode::Aggressive);
    let off = run_mode(DenoiseMode::Off);

    // Verify Off is bit-exact passthrough.
    assert_eq!(off, noisy);

    // Reference clean speech passed through the same linear 75 Hz Butterworth HPF
    // (isolates spectral noise suppression from the IIR HPF's all-pass phase response
    // at low frequencies, per ITU/IEEE speech-enhancement evaluation practice).
    let clean_hp = high_pass_rumble(&clean, RUMBLE_HP_HZ);

    let (lag_b, bal_aligned) = align_best(&clean_hp[lead_in..], &balanced[lead_in..]);
    let len_b = (total - lead_in).min(bal_aligned.len());
    let out_snr_bal = snr_db(&clean_hp[lead_in..lead_in + len_b], &bal_aligned[..len_b]);
    let snr_gain_bal = out_snr_bal - input_snr;
    let corr_bal_hp = pearson_corr(&clean_hp[lead_in..lead_in + len_b], &bal_aligned[..len_b]);
    let corr_bal_raw = pearson_corr(&clean[lead_in..lead_in + len_b], &bal_aligned[..len_b]);

    let (_, agg_aligned) = align_best(&clean_hp[lead_in..], &aggressive[lead_in..]);
    let len_a = (total - lead_in).min(agg_aligned.len());
    let out_snr_agg = snr_db(&clean_hp[lead_in..lead_in + len_a], &agg_aligned[..len_a]);
    let snr_gain_agg = out_snr_agg - input_snr;
    let corr_agg_hp = pearson_corr(&clean_hp[lead_in..lead_in + len_a], &agg_aligned[..len_a]);

    // Fan-only region attenuation (first 0.3..1.0 s).
    let fan_in_p = power(&noisy[4800..lead_in]);
    let fan_bal_p = power(&balanced[4800 + lag_b..lead_in + lag_b]);
    let fan_supp_db = 10.0 * (fan_in_p / fan_bal_p.max(1e-12)).log10();

    // Diagnostic decomposition: check scale bias and clean-only passthrough SNR.
    let clean_only = {
        let mut den = SpectralDenoiser::new(DenoiseMode::Balanced);
        let mut out = vec![0.0f32; total];
        let mut hop_in = [0.0f32; DENOISE_HOP];
        let mut hop_out = [0.0f32; DENOISE_HOP];
        for h in 0..(total / DENOISE_HOP) {
            let s = h * DENOISE_HOP;
            hop_in.copy_from_slice(&clean[s..s + DENOISE_HOP]);
            den.process_hop(&hop_in, &mut hop_out);
            out[s..s + DENOISE_HOP].copy_from_slice(&hop_out);
        }
        out
    };
    let clean_pass_snr = snr_db(
        &clean_hp[lead_in..lead_in + len_b],
        &clean_only[lead_in + lag_b..lead_in + lag_b + len_b],
    );
    let scale_ratio = (power(&bal_aligned[..len_b]) / power(&clean_hp[lead_in..lead_in + len_b])).sqrt();
    let si_sdr_bal = {
        let c = &clean_hp[lead_in..lead_in + len_b];
        let e = &bal_aligned[..len_b];
        let dot: f64 = c.iter().zip(e).map(|(&a, &b)| f64::from(a) * f64::from(b)).sum();
        let cc: f64 = c.iter().map(|&a| f64::from(a) * f64::from(a)).sum();
        let alpha = (dot / cc) as f32;
        let scaled: Vec<f32> = c.iter().map(|&a| a * alpha).collect();
        snr_db(&scaled, e)
    };
    // Also check noise-only residual during speech pauses vs active speech.
    let (mut active_sig, mut active_err, mut pause_err) = (0.0f64, 0.0f64, 0.0f64);
    let (mut active_n, mut pause_n) = (0usize, 0usize);
    for i in 0..len_b {
        let c = clean_hp[lead_in + i];
        let d = bal_aligned[i] - c;
        if c.abs() > 0.01 {
            active_sig += f64::from(c * c);
            active_err += f64::from(d * d);
            active_n += 1;
        } else {
            pause_err += f64::from(d * d);
            pause_n += 1;
        }
    }
    // Also inspect oracle Wiener ceiling & error distribution across speech vs noise bands.
    let (oracle_snr, speech_band_err_pct) = {
        use rustfft::{num_complex::Complex32, FftPlanner};
        let fft = FftPlanner::<f32>::new().plan_fft_forward(512);
        let mut bc = [Complex32::default(); 512];
        let mut bn = [Complex32::default(); 512];
        let mut be = [Complex32::default(); 512];
        let (mut sig_tot, mut oracle_err, mut err_in_speech_bins, mut err_in_noise_bins) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let n_hp = high_pass_rumble(&noise, RUMBLE_HP_HZ);
        let mut pos = 0usize;
        while pos + 512 <= len_b {
            for i in 0..512 {
                let w = 0.5 - 0.5 * (TAU * i as f32 / 512.0).cos();
                let c = clean_hp[lead_in + pos + i];
                let ns = n_hp[lead_in + pos + i];
                let er = bal_aligned[pos + i] - c;
                bc[i] = Complex32::new(c * w, 0.0);
                bn[i] = Complex32::new(ns * w, 0.0);
                be[i] = Complex32::new(er * w, 0.0);
            }
            fft.process(&mut bc);
            fft.process(&mut bn);
            fft.process(&mut be);
            for k in 0..257 {
                let ps = f64::from(bc[k].norm_sqr());
                let pn = f64::from(bn[k].norm_sqr());
                let pe = f64::from(be[k].norm_sqr());
                sig_tot += ps;
                oracle_err += (ps * pn) / (ps + pn + 1e-18);
                if ps > pn {
                    err_in_speech_bins += pe;
                } else {
                    err_in_noise_bins += pe;
                }
            }
            pos += 256;
        }
        (
            10.0 * (sig_tot / oracle_err.max(1e-18)).log10(),
            100.0 * err_in_speech_bins / (err_in_speech_bins + err_in_noise_bins).max(1e-18),
        )
    };
    println!(
        "\n[BENCH:DENOISE:DIAG] clean_pass_snr={clean_pass_snr:.2} dB | scale_ratio={scale_ratio:.3} | si_sdr={si_sdr_bal:.2} dB | active_snr={:.2} dB (n={active_n}) | pause_res_db={:.2} dB (n={pause_n}) | oracle_wiener_snr={oracle_snr:.2} dB | err_in_speech_bins={speech_band_err_pct:.1}%",
        10.0 * (active_sig / active_err.max(1e-12)).log10(),
        10.0 * ((pause_err / pause_n.max(1) as f64) / (active_sig / active_n.max(1) as f64)).log10(),
    );

    println!(
        "\n[BENCH:DENOISE] input_snr={input_snr:.2} dB | balanced_out={out_snr_bal:.2} dB (gain=+{snr_gain_bal:.2} dB, corr_hp={corr_bal_hp:.4}, corr_raw={corr_bal_raw:.4}, fan_floor_supp=-{fan_supp_db:.2} dB, lag={lag_b} smp) | aggressive_out={out_snr_agg:.2} dB (gain=+{snr_gain_agg:.2} dB, corr_hp={corr_agg_hp:.4})"
    );

    // Also verify on real Kokoro-82M speech when installed locally.
    let kokoro_dir = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".hanzo/models/speech/kokoro"))
        .filter(|p| p.join("model.onnx").exists());
    if let Some(kdir) = kokoro_dir {
        if let Ok(kokoro) = crate::say::Kokoro::new(&kdir) {
            if let Ok(sp) = kokoro.say(
                "Please open the calendar and check my unread messages.",
                Language::En,
                Manner::default(),
            ) {
                let real_16k = crate::mel::resample(&sp.sound, sp.rate, RATE);
                let mut r_clean = vec![0.0f32; lead_in + real_16k.len()];
                r_clean[lead_in..].copy_from_slice(&real_16k);
                let r_total = (r_clean.len() / DENOISE_HOP) * DENOISE_HOP;
                r_clean.truncate(r_total);
                let mut r_noise = synthetic_fan_noise(r_total, 0x7711_aa22);
                let ps = power(&r_clean[lead_in..]);
                let pn = power(&r_noise[lead_in..]);
                let sc = ((ps / 10.0f32.powf(5.0 / 10.0)) / pn).sqrt();
                for v in &mut r_noise {
                    *v *= sc;
                }
                let r_noisy: Vec<f32> = r_clean.iter().zip(&r_noise).map(|(a, b)| a + b).collect();
                let r_hp = high_pass_rumble(&r_clean, RUMBLE_HP_HZ);
                let mut den = SpectralDenoiser::new(DenoiseMode::Balanced);
                let r_out = den.process(&r_noisy);
                let (_, r_al) = align_best(&r_hp[lead_in..], &r_out[lead_in..]);
                let r_len = (r_total - lead_in).min(r_al.len());
                let r_in_snr = snr_db(&r_clean[lead_in..], &r_noisy[lead_in..]);
                let r_out_snr = snr_db(&r_hp[lead_in..lead_in + r_len], &r_al[..r_len]);
                let r_corr = pearson_corr(&r_hp[lead_in..lead_in + r_len], &r_al[..r_len]);
                println!(
                    "[BENCH:DENOISE:REAL_KOKORO] input_snr={r_in_snr:.2} dB | balanced_out={r_out_snr:.2} dB (gain=+{:.2} dB, corr_hp={r_corr:.4})",
                    r_out_snr - r_in_snr
                );
            }
        }
    }

    assert!(
        snr_gain_bal >= 10.0,
        "Balanced SNR improvement must be >= +10.0 dB, got +{snr_gain_bal:.2} dB"
    );
    assert!(
        corr_bal_hp > 0.85 && corr_bal_raw > 0.85,
        "Balanced speech correlation must be > 0.85, got hp={corr_bal_hp:.4} raw={corr_bal_raw:.4}"
    );
    assert!(
        snr_gain_agg >= 10.0,
        "Aggressive SNR improvement must be >= +10.0 dB, got +{snr_gain_agg:.2} dB"
    );
    assert!(
        corr_agg_hp > 0.85,
        "Aggressive speech correlation must be > 0.85, got {corr_agg_hp:.4}"
    );
}

#[test]
fn bench_nlms_aec_erle_double_talk_and_vad_onset() {
    // Realistic room impulse response spanning 0..12 ms (192 samples) inside 256 taps.
    let mut rir = vec![0.0f32; 192];
    let taps_spec: &[(usize, f32)] = &[
        (16, 0.48),
        (29, -0.22),
        (47, 0.16),
        (71, -0.11),
        (103, 0.075),
        (137, -0.045),
        (171, 0.025),
    ];
    for &(idx, g) in taps_spec {
        rir[idx] = g;
    }

    let phase1 = 16_000 * 2; // 2.0 s TTS playback only (convergence + ERLE check)
    let phase2 = 16_000 * 2; // 2.0 s simultaneous double-talk (TTS + human barge-in)
    let total = phase1 + phase2;

    // Far-end TTS speech signal (broadband speech-like excitation).
    let mut rng = Rng::new(0xfeed_cafe);
    let tts_voiced = synthetic_speech(total, 145.0, [480.0, 1380.0, 2450.0], 0.1);
    let far: Vec<f32> = tts_voiced
        .iter()
        .map(|&s| s + 0.04 * rng.next_unit())
        .collect();

    // Convolve far-end TTS through simulated room impulse response.
    let mut echo = vec![0.0f32; total];
    for i in 0..total {
        let mut acc = 0.0f32;
        for &(delay, gain) in taps_spec {
            if i >= delay {
                acc += gain * far[i - delay];
            }
        }
        echo[i] = acc;
    }

    // Human barge-in speech starting cleanly at t = 2.0 s (phase1).
    let human_phrase = synthetic_speech(phase2, 215.0, [640.0, 1820.0, 2920.0], 1.7);
    let mut near = echo.clone();
    for i in 0..phase2 {
        near[phase1 + i] += human_phrase[i];
    }

    let mut aec = NlmsAec::new(NlmsConfig::default());
    let mut out = vec![0.0f32; total];
    let mut weights_before_dt = Vec::new();

    for h in 0..(total / BLOCK) {
        let s = h * BLOCK;
        if s == phase1 {
            weights_before_dt = aec.weights().to_vec();
        }
        aec.process_block(&far[s..s + BLOCK], &near[s..s + BLOCK], &mut out[s..s + BLOCK]);
    }

    // 1. Measure steady-state ERLE over the second half of Phase 1 (1.0 s .. 2.0 s).
    let erle_start = 16_000;
    let p_echo_in = power(&near[erle_start..phase1]);
    let p_echo_res = power(&out[erle_start..phase1]);
    let erle_db = 10.0 * (p_echo_in / p_echo_res.max(1e-12)).log10();

    // 2. Measure double-talk human speech preservation & weight stability over Phase 2.
    let dt_out = &out[phase1..];
    let dt_human = &human_phrase;
    let dot_oh: f64 = dt_out
        .iter()
        .zip(dt_human)
        .map(|(&o, &h)| f64::from(o) * f64::from(h))
        .sum();
    let dot_hh: f64 = dt_human.iter().map(|&h| f64::from(h) * f64::from(h)).sum();
    let retained_gain = (dot_oh / dot_hh.max(1e-12)) as f32;
    let speech_energy_retention_pct = (retained_gain * retained_gain * 100.0).min(100.0);
    let dt_corr = pearson_corr(dt_human, dt_out);

    let stats = aec.stats();
    let w_norm_before = weights_before_dt
        .iter()
        .map(|w| w * w)
        .sum::<f32>()
        .sqrt()
        .max(1e-6);
    let w_drift_pct = 100.0
        * aec
            .weights()
            .iter()
            .zip(&weights_before_dt)
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            .sqrt()
        / w_norm_before;

    // 3. Measure VAD onset latency on barge-in (starting at phase1) using energy/SNR
    //    frame onset AND real Silero VAD when locally present.
    let floor_p = p_echo_res.max(1e-7);
    let mut energy_onset_ms: Option<f32> = None;
    for (idx, block) in dt_out.chunks_exact(BLOCK).enumerate() {
        if power(block) > floor_p * 12.0 {
            energy_onset_ms = Some((idx + 1) as f32 * 10.0);
            break;
        }
    }
    let energy_onset_ms = energy_onset_ms.expect("barge-in energy onset not detected");

    // Also run real Silero VAD if available in ~/.hanzo/models/speech/vad/silero_vad.onnx.
    let silero_path = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".hanzo/models/speech/vad/silero_vad.onnx"))
        .filter(|p| p.exists());
    let silero_onset_ms = if let Some(path) = silero_path {
        let mut vad = Vad::new(&path).expect("silero vad");
        // Verify zero false VAD triggers during converged TTS-only tail (1.2 s .. 2.0 s).
        let mut false_triggers = 0usize;
        for frame in out[19_200..phase1].chunks_exact(FRAME) {
            if vad.speech(frame).expect("vad") >= 0.5 {
                false_triggers += 1;
            }
        }
        assert_eq!(
            false_triggers, 0,
            "AEC residual must not false-trigger Silero VAD during TTS playback"
        );
        let mut found = None;
        for (idx, frame) in dt_out.chunks_exact(FRAME).enumerate() {
            if vad.speech(frame).expect("vad") >= 0.5 {
                found = Some((idx + 1) as f32 * (FRAME as f32 * 1000.0 / SR));
                break;
            }
        }
        found
    } else {
        None
    };

    let vad_onset_ms = silero_onset_ms.unwrap_or(energy_onset_ms);

    println!(
        "\n[BENCH:AEC] ERLE=+{erle_db:.2} dB | double_talk_retention={speech_energy_retention_pct:.2}% (corr={dt_corr:.4}, dtd_frames={}, weight_drift={w_drift_pct:.2}%) | vad_onset={vad_onset_ms:.1} ms (energy_onset={energy_onset_ms:.1} ms, silero={silero_onset_ms:?})",
        stats.dtd_frames
    );

    assert!(erle_db >= 12.0, "ERLE must be >= +12.0 dB, got +{erle_db:.2} dB");
    assert!(stats.dtd_frames > 0, "DTD must engage during double-talk");
    assert!(
        speech_energy_retention_pct >= 75.0,
        "Double-talk human speech preservation must be >= 75%, got {speech_energy_retention_pct:.2}%"
    );
    assert!(
        vad_onset_ms < 80.0,
        "Barge-in VAD onset latency must be < 80 ms, got {vad_onset_ms:.1} ms"
    );
}

#[test]
fn bench_realtime_dsp_hop_throughput() {
    let mut denoiser = SpectralDenoiser::new(DenoiseMode::Balanced);
    let mut nlms = NlmsAec::new(NlmsConfig::default());

    let hops = 1_000usize;
    let warmup = 50usize;
    let far = synthetic_speech((hops + warmup) * BLOCK, 150.0, [500.0, 1500.0, 2500.0], 0.2);
    let noise = synthetic_fan_noise((hops + warmup) * BLOCK, 0x1337_beef);
    let near: Vec<f32> = far.iter().zip(&noise).map(|(f, n)| 0.4 * f + 0.1 * n).collect();

    let mut aec_out = [0.0f32; BLOCK];
    let mut den_out = [0.0f32; DENOISE_HOP];
    let mut hop_in = [0.0f32; DENOISE_HOP];

    // Warmup both stages.
    for h in 0..warmup {
        let s = h * BLOCK;
        nlms.process_block(&far[s..s + BLOCK], &near[s..s + BLOCK], &mut aec_out);
        denoiser.process_hop(&aec_out, &mut den_out);
    }

    // 1. Measure SpectralDenoiser::process_hop alone.
    let t0 = Instant::now();
    for h in warmup..(warmup + hops) {
        let s = h * DENOISE_HOP;
        hop_in.copy_from_slice(&near[s..s + DENOISE_HOP]);
        denoiser.process_hop(&hop_in, &mut den_out);
    }
    let denoise_us = t0.elapsed().as_secs_f64() * 1e6 / hops as f64;

    // 2. Measure NlmsAec::process_block (256 taps) alone.
    let t1 = Instant::now();
    for h in warmup..(warmup + hops) {
        let s = h * BLOCK;
        nlms.process_block(&far[s..s + BLOCK], &near[s..s + BLOCK], &mut aec_out);
    }
    let nlms_us = t1.elapsed().as_secs_f64() * 1e6 / hops as f64;

    // 3. Measure combined real-time capture pipeline (NLMS AEC + SpectralDenoiser).
    let t2 = Instant::now();
    for h in warmup..(warmup + hops) {
        let s = h * BLOCK;
        nlms.process_block(&far[s..s + BLOCK], &near[s..s + BLOCK], &mut aec_out);
        denoiser.process_hop(&aec_out, &mut den_out);
    }
    let combined_us = t2.elapsed().as_secs_f64() * 1e6 / hops as f64;
    let rtf = combined_us / 10_000.0;

    println!(
        "\n[BENCH:THROUGHPUT] denoise={denoise_us:.1} us/10ms | nlms_{}={nlms_us:.1} us/10ms | combined={combined_us:.1} us/10ms (RTF={rtf:.4}x)",
        nlms.config().taps
    );

    assert!(
        denoise_us < 1000.0,
        "SpectralDenoiser hop must be < 1000 us, got {denoise_us:.1} us"
    );
    assert!(
        combined_us < 1000.0,
        "Combined DSP hop must be < 1000 us (< 0.10x RT), got {combined_us:.1} us"
    );
}

#[test]
fn bench_luxtts_engine_config_48k_and_voice_cloning() {
    // 1. Strict Apache-2.0 metadata & MouthKind serialization check.
    assert_eq!(LUXTTS_LICENSE, "Apache-2.0");
    assert_eq!(LUXTTS_METADATA.license, "Apache-2.0");
    assert_eq!(LUXTTS_METADATA.sample_rate, 48_000);
    assert_eq!(LUXTTS_METADATA.default_steps, 4);
    assert_eq!(LUXTTS_RATE, 48_000);
    assert_eq!(LUXTTS_DEFAULT_STEPS, 4);
    assert!(!LUXTTS_METADATA.assets.is_empty());

    let serialized = serde_json::to_string(&MouthKind::LuxTts).unwrap();
    assert_eq!(serialized, "\"lux_tts\"");
    let roundtrip: MouthKind = serde_json::from_str(&serialized).unwrap();
    assert_eq!(roundtrip, MouthKind::LuxTts);

    // 2. Config validation & 4-step shifted Euler flow-matching schedule.
    let cfg = LuxTtsConfig::default();
    assert!(cfg.validate().is_ok());
    let schedule = cfg.flow_schedule().unwrap();
    assert_eq!(schedule.len(), 5);
    assert_eq!(schedule[0], 0.0);
    assert_eq!(schedule[4], 1.0);
    for w in schedule.windows(2) {
        assert!(w[1] > w[0], "schedule must be strictly increasing: {schedule:?}");
    }

    for bad in [
        LuxTtsConfig { steps: 0, ..cfg.clone() },
        LuxTtsConfig { steps: 32, ..cfg.clone() },
        LuxTtsConfig { output_rate: 4_000, ..cfg.clone() },
        LuxTtsConfig { guidance_scale: 0.1, ..cfg.clone() },
        LuxTtsConfig { t_shift: 5.0, ..cfg.clone() },
        LuxTtsConfig { target_rms: 0.0, ..cfg.clone() },
    ] {
        assert!(bad.validate().is_err(), "expected invalid config rejection: {bad:?}");
    }

    // 3. Zero-shot 3-second WAV voice-cloning prompt handling.
    let tmp = std::env::temp_dir().join(format!("hanzo-luxtts-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();

    // Short 1.5 s prompt must be refused cleanly.
    let short_wav = wav_pcm16(&synthetic_speech(24_000, 180.0, [500.0, 1500.0, 2600.0], 0.0), 16_000);
    let short_path = tmp.join("short.wav");
    fs::write(&short_path, short_wav).unwrap();
    assert!(VoicePrompt::from_wav(&short_path, None).is_err());

    // Valid 3.2 s prompt @ 16 kHz resamples cleanly to 48 kHz and builds unit-norm embedding.
    let ref_a = synthetic_speech(51_200, 140.0, [460.0, 1320.0, 2400.0], 0.2);
    let ref_b = synthetic_speech(51_200, 245.0, [740.0, 2100.0, 3200.0], 1.9);
    let path_a = tmp.join("speaker_a.wav");
    let path_b = tmp.join("speaker_b.wav");
    fs::write(&path_a, wav_pcm16(&ref_a, 16_000)).unwrap();
    fs::write(&path_b, wav_pcm16(&ref_b, 16_000)).unwrap();

    let prompt_a = VoicePrompt::from_wav(&path_a, Some("Hello world.".into())).unwrap();
    let prompt_b = VoicePrompt::from_wav(&path_b, None).unwrap();
    assert!(prompt_a.duration_secs >= 3.0);
    assert_eq!(prompt_a.embedding.len(), LUXTTS_SPEAKER_DIM);
    let norm_a: f32 = prompt_a.embedding.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm_a - 1.0).abs() < 1e-4, "speaker embedding norm={norm_a}");
    let cosine: f32 = prompt_a
        .embedding
        .iter()
        .zip(&prompt_b.embedding)
        .map(|(a, b)| a * b)
        .sum();
    assert!(cosine < 0.995, "distinct voices should yield distinct embeddings: cos={cosine}");

    // 4. End-to-end 4-step flow-matching 48 kHz synthesis + device-rate resampling.
    let mut step_times = Vec::new();
    let speech_48k = LuxTts::synthesize_with_flow_fn(
        &cfg,
        "Hanzo voice runs at 48 kilohertz with four flow matching steps.",
        Manner::default(),
        Some(&prompt_a),
        |latent, t, guidance, speaker, _frames| {
            step_times.push(t);
            let bias = speaker[0] * 0.25 * guidance;
            latent.iter().map(|&x| -0.6 * x + bias).collect()
        },
        |latent, frames| {
            let n = frames * LUXTTS_FRAME_SAMPLES;
            let mut wav = vec![0.0f32; n];
            let f0 = 180.0 + 40.0 * latent[0].tanh();
            for (i, dst) in wav.iter_mut().enumerate() {
                let t = i as f32 / LUXTTS_RATE as f32;
                *dst = 0.25 * (TAU * f0 * t).sin() + 0.10 * (TAU * 2.0 * f0 * t).sin();
            }
            wav
        },
    )
    .unwrap();

    assert_eq!(step_times.len(), 4, "must run exactly 4 distilled flow steps");
    assert_eq!(speech_48k.rate, 48_000);
    assert!(speech_48k.sound.len() >= 48_000 / 2);
    assert!(speech_48k.sound.iter().all(|v| v.is_finite()));

    let dur_48k = speech_48k.sound.len() as f32 / speech_48k.rate as f32;
    let resampled_16k = resample_speech(
        crate::say::Speech {
            sound: speech_48k.sound.clone(),
            rate: speech_48k.rate,
        },
        16_000,
    );
    assert_eq!(resampled_16k.rate, 16_000);
    let dur_16k = resampled_16k.sound.len() as f32 / resampled_16k.rate as f32;
    assert!((dur_48k - dur_16k).abs() < 0.02);

    // 5. Missing model folder is rejected cleanly by Mouth::open(MouthKind::LuxTts).
    let missing = Mouth::open(MouthConfig {
        kind: MouthKind::LuxTts,
        models: tmp.clone(),
        language: Language::En,
        tts_url: None,
        voice_prompt: Some(path_a.clone()),
    });
    assert!(missing.is_err());

    // 6. Optional Kokoro Apache-2.0 fallback integration at 48 kHz when local models exist.
    let kokoro_dir = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".hanzo/models/speech/kokoro"))
        .filter(|p| p.join("model.onnx").exists());
    let mut fallback_samples = 0usize;
    if let Some(kdir) = kokoro_dir {
        let lux = LuxTts::open_or_kokoro_fallback(&tmp.join("luxtts"), &kdir, cfg).unwrap();
        assert!(lux.is_fallback());
        let out = lux
            .say("LuxTTS 48 kilohertz ready.", Language::En, Manner::default())
            .unwrap();
        assert_eq!(out.rate, 48_000);
        assert!(out.sound.len() > 12_000);
        fallback_samples = out.sound.len();
    }

    let _ = fs::remove_dir_all(&tmp);
    println!(
        "\n[BENCH:LUXTTS] license={LUXTTS_LICENSE} | rate={LUXTTS_RATE} Hz | flow_steps={} | prompt_dur={:.2} s | synth_48k_samples={} | resampled_16k_samples={} | kokoro_48k_fallback_samples={fallback_samples}",
        step_times.len(),
        prompt_a.duration_secs,
        speech_48k.sound.len(),
        resampled_16k.sound.len()
    );
}
