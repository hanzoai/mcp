//! Pure-Rust voice clone profile vault tests and quality/latency benchmark suite.

use std::{
    f32::consts::TAU,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use crate::{
    hear::wav_pcm16,
    say::{
        luxtts::{decode_wav_mono, LUXTTS_FRAME_SAMPLES, LUXTTS_RATE},
        LuxTts, LuxTtsConfig, Manner, VoicePrompt,
    },
};

use super::*;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_vault_dir(tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("hanzo-cv-{tag}-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct Rng(u32);
impl Rng {
    fn new(seed: u32) -> Self { Rng(seed | 1) }
    fn next_unit(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13; x ^= x >> 17; x ^= x << 5;
        self.0 = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

/// Source-filter harmonic voice synthesizer with vocal-tract formants & syllable cadence.
fn synth_speaker(rate: u32, secs: f32, f0_hz: f32, formants: [f32; 3], syl_hz: f32, seed: f32) -> Vec<f32> {
    let (n, sr, bw) = ((rate as f32 * secs).round() as usize, rate as f32, [90.0f32, 130.0, 190.0]);
    let max_harm = ((sr * 0.45) / f0_hz).floor().min(36.0) as usize;
    let mut harm_amp = vec![0.0f32; max_harm + 1];
    for (h, slot) in harm_amp.iter_mut().enumerate().skip(1) {
        let freq = h as f32 * f0_hz;
        let glottal = 1.0 / (h as f32).powf(0.85);
        let mut tract = 0.08f32;
        for (k, gain) in [1.0f32, 0.65, 0.38].into_iter().enumerate() {
            let d = (freq - formants[k]) / bw[k];
            tract += gain / (1.0 + d * d);
        }
        *slot = glottal * tract;
    }
    let mut out = vec![0.0f32; n];
    let mut phase = seed;
    for (i, dst) in out.iter_mut().enumerate() {
        let t = i as f32 / sr;
        let syl = (TAU * syl_hz * t + seed).sin();
        let phrase = (TAU * 0.35 * t + seed * 0.5).sin();
        // Natural conversational syllable + brief ~250 ms breath pauses (not 1s dead air).
        let env = if syl > -0.15 && phrase > -0.78 { ((syl + 0.15) / 1.15).powf(0.65) } else { 0.0 };
        let f0 = f0_hz * (1.0 + 0.035 * (TAU * 0.7 * t + seed).sin());
        phase += TAU * f0 / sr;
        let mut sample = 0.0f32;
        for (h, &a) in harm_amp.iter().enumerate().skip(1) {
            sample += a * (h as f32 * phase).sin();
        }
        *dst = 0.14 * env * sample;
    }
    out
}

/// Broadband pink + white fan airflow + 120/240 Hz tonal hum + 35 Hz chassis rumble.
fn synth_fan_noise(rate: u32, len: usize, seed: u32) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let (sr, mut b0, mut b1, mut b2) = (rate as f32, 0.0f32, 0.0f32, 0.0f32);
    let mut out = vec![0.0f32; len];
    for (i, dst) in out.iter_mut().enumerate() {
        let w = rng.next_unit();
        b0 = 0.99765 * b0 + w * 0.0990460;
        b1 = 0.96300 * b1 + w * 0.2965164;
        b2 = 0.57000 * b2 + w * 1.0526913;
        let t = i as f32 / sr;
        let hum = 0.22 * (TAU * 120.0 * t + 0.3).sin()
            + 0.14 * (TAU * 240.0 * t + 1.1).sin()
            + 0.18 * (TAU * 35.0 * t).sin();
        *dst = (b0 + b1 + b2 + w * 0.1848) * 0.12 + w * 0.45 + hum;
    }
    out
}

/// Mixes stationary fan noise into `speech` so active speech SNR equals `target_snr_db`.
fn mix_at_snr_db(speech: &[f32], rate: u32, target_snr_db: f32, seed: u32) -> Vec<f32> {
    let noise = synth_fan_noise(rate, speech.len(), seed);
    let frame = (rate / 50) as usize;
    let mut active_p = Vec::new();
    for chunk in speech.chunks_exact(frame) {
        let p = chunk.iter().map(|s| s * s).sum::<f32>() / frame as f32;
        if p > 1e-6 { active_p.push(p); }
    }
    let sp = active_p.iter().sum::<f32>() / active_p.len().max(1) as f32;
    let np = noise.iter().map(|s| s * s).sum::<f32>() / noise.len().max(1) as f32;
    let scale = ((sp / 10.0f32.powf(target_snr_db / 10.0)) / np.max(1e-12)).sqrt();
    speech.iter().zip(&noise).map(|(&s, &n)| (s + n * scale).clamp(-0.95, 0.95)).collect()
}

fn pad_silence(speech: &[f32], rate: u32, lead_s: f32, trail_s: f32) -> Vec<f32> {
    let (lead, trail) = ((rate as f32 * lead_s).round() as usize, (rate as f32 * trail_s).round() as usize);
    let mut out = vec![0.0f32; lead + speech.len() + trail];
    out[lead..lead + speech.len()].copy_from_slice(speech);
    out
}

fn stereo_interleave(mono: &[f32]) -> Vec<f32> {
    mono.iter().flat_map(|&s| [s * 0.95, s * 1.05]).collect()
}

#[test]
fn sha256_matches_nist_fips_180_4_vectors() {
    assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn stereo_pcm16_and_f32_downmix_trim_normalize_and_deduplicate() {
    let dir = temp_vault_dir("dedup");
    let vault = VoiceCloneVault::open(&dir).unwrap();
    let speech = synth_speaker(44_100, 4.5, 115.0, [440.0, 1160.0, 2380.0], 2.2, 0.3);
    let stereo_f32 = stereo_interleave(&pad_silence(&speech, 44_100, 0.8, 0.9));

    let opts = EnrollOptions::consented("Baritone Studio").with_transcript("Testing studio clone.");
    let p1 = vault.enroll_from_pcm(&stereo_f32, 44_100, 2, opts.clone()).unwrap();
    let p2 = vault.enroll_from_pcm(&stereo_f32, 44_100, 2, opts).unwrap();
    assert_eq!(p1.id, p2.id);
    assert_eq!(p1.sha256, p2.sha256);
    assert_eq!(vault.list_profiles().unwrap().len(), 1);
    assert!((3.5..=5.2).contains(&p1.duration_secs), "dur={}", p1.duration_secs);
    assert!(!p1.denoised && !p1.auto_cropped && p1.consent_recorded);
    assert_eq!(p1.compatible_backends, vec!["luxtts", "qwen3-tts"]);
    assert!((p1.f0_hz - 115.0).abs() < 12.0, "f0={}", p1.f0_hz);
    assert!((p1.rms_dbfs - TARGET_RMS_DBFS).abs() < 0.25, "rms={:.2}", p1.rms_dbfs);
    assert!(p1.true_peak_dbfs <= TRUE_PEAK_CEILING_DBFS + 0.01, "tp={:.2}", p1.true_peak_dbfs);

    let (s48, r48) = decode_wav_mono(&fs::read(&p1.wav_48k_path).unwrap()).unwrap();
    let (s24, r24) = decode_wav_mono(&fs::read(&p1.wav_24k_path).unwrap()).unwrap();
    assert_eq!((r48, r24), (48_000, 24_000));
    assert!(s48[0].abs() < 1e-3 && s48[s48.len() - 1].abs() < 1e-3);
    assert!((linear_to_dbfs(rms_level(&s48)) - (-18.0)).abs() < 0.3);
    assert!((linear_to_dbfs(rms_level(&s24)) - (-18.0)).abs() < 0.3);

    let mut pcm16 = Vec::with_capacity(stereo_f32.len() * 2);
    for &s in &stereo_f32 {
        pcm16.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    let p_pcm16 = vault
        .enroll_from_pcm16_le(&pcm16, 44_100, 2, EnrollOptions::consented("Baritone PCM16"))
        .unwrap();
    assert!(speaker_similarity(&p1.fingerprint, &p_pcm16.fingerprint) > 0.99);
    // Verify C1 peak-safe limiter holds true peak <= -1.0 dBFS even under high-crest transients.
    let mut spiky = speech.clone();
    for k in (1000..spiky.len()).step_by(8_000) {
        spiky[k] = 0.95;
    }
    let (spiky_rms, spiky_tp) = normalize_loudness_c1(&mut spiky);
    assert!((spiky_rms - TARGET_RMS_DBFS).abs() < 0.25, "spiky_rms={spiky_rms:.2}");
    assert!(spiky_tp <= TRUE_PEAK_CEILING_DBFS + 0.01, "spiky_tp={spiky_tp:.2}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_unconsented_clipped_too_short_and_silent_inputs() {
    let dir = temp_vault_dir("gates");
    let vault = VoiceCloneVault::open(&dir).unwrap();
    let clean = synth_speaker(16_000, 4.0, 190.0, [580.0, 1650.0, 2750.0], 2.4, 0.7);
    let clean_wav = wav_pcm16(&clean, 16_000);

    // Unconsented refused before writing anything.
    assert!(vault
        .enroll_from_wav(
            &clean_wav,
            EnrollOptions { name: "No Consent".into(), consent_confirmed: false, transcript: None }
        )
        .is_err());
    assert!(vault.list_profiles().unwrap().is_empty());

    // Too short (1.4 s speech padded with silence).
    let short = pad_silence(&synth_speaker(16_000, 1.4, 190.0, [580.0, 1650.0, 2750.0], 2.4, 0.7), 16_000, 1.5, 1.5);
    assert!(vault.enroll_from_wav(&wav_pcm16(&short, 16_000), EnrollOptions::consented("Short")).is_err());

    // Clipped (>= 1% rails).
    let clipped: Vec<f32> = clean.iter().map(|&s| (s * 20.0).clamp(-1.0, 1.0)).collect();
    assert!(vault.enroll_from_pcm(&clipped, 16_000, 1, EnrollOptions::consented("Clipped")).is_err());

    // Silent & pure stationary noise (< 12 dB SNR).
    assert!(vault.enroll_from_pcm(&vec![0.0f32; 64_000], 16_000, 1, EnrollOptions::consented("Silent")).is_err());
    let noise: Vec<f32> = synth_fan_noise(16_000, 64_000, 0xdead_beef).into_iter().map(|s| s * 0.15).collect();
    assert!(vault.enroll_from_pcm(&noise, 16_000, 1, EnrollOptions::consented("Noise")).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn long_20s_recording_auto_crops_cleanest_6s_high_snr_window() {
    let dir = temp_vault_dir("crop20s");
    let vault = VoiceCloneVault::open(&dir).unwrap();
    let sr = 16_000u32;
    let s1 = mix_at_snr_db(&synth_speaker(sr, 7.0, 145.0, [490.0, 1380.0, 2500.0], 2.3, 0.2), sr, 6.0, 101);
    let s2 = synth_speaker(sr, 7.0, 145.0, [490.0, 1380.0, 2500.0], 2.3, 1.1);
    let s3 = mix_at_snr_db(&synth_speaker(sr, 6.0, 145.0, [490.0, 1380.0, 2500.0], 2.3, 2.3), sr, 6.0, 202);
    let mut full = Vec::with_capacity(s1.len() + s2.len() + s3.len());
    full.extend_from_slice(&s1);
    full.extend_from_slice(&s2);
    full.extend_from_slice(&s3);

    let profile = vault.enroll_from_pcm(&full, sr, 1, EnrollOptions::consented("Long 20s")).unwrap();
    assert!(profile.auto_cropped);
    assert!((profile.duration_secs - AUTO_CROP_WINDOW_SECS).abs() < 0.15, "dur={:.2}", profile.duration_secs);
    assert!(profile.snr_db >= MIN_SPEECH_SNR_DB);
    assert!((profile.rms_dbfs - TARGET_RMS_DBFS).abs() < 0.25);
    assert!(profile.true_peak_dbfs <= TRUE_PEAK_CEILING_DBFS + 0.01);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn volatile_delete_zeroizes_wav_bytes_before_unlinking() {
    let dir = temp_vault_dir("zeroize");
    let vault = VoiceCloneVault::open(&dir).unwrap();
    let soprano = synth_speaker(24_000, 3.8, 225.0, [710.0, 2050.0, 3150.0], 2.6, 0.5);
    let profile = vault
        .enroll_from_wav(&wav_pcm16(&soprano, 24_000), EnrollOptions::consented("Soprano Zeroize"))
        .unwrap();

    // Verify in-place volatile zeroize scrubs every byte to 0x00 before unlink.
    let probe = dir.join("probe_zeroize.wav");
    fs::copy(&profile.wav_48k_path, &probe).unwrap();
    let orig = fs::read(&probe).unwrap();
    assert!(orig.iter().any(|&b| b != 0));
    assert_eq!(volatile_zeroize_file_in_place(&probe).unwrap() as usize, orig.len());
    let after = fs::read(&probe).unwrap();
    assert_eq!(after.len(), orig.len());
    assert!(after.iter().all(|&b| b == 0));
    fs::remove_file(&probe).unwrap();

    assert!(vault.delete_profile("Soprano Zeroize").unwrap());
    assert!(!profile.wav_48k_path.exists() && !profile.wav_24k_path.exists());
    assert!(vault.get_profile(&profile.id).unwrap().is_none());
    assert!(!vault.delete_profile("Soprano Zeroize").unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn luxtts_resolves_vault_profile_name_and_id_at_48khz() {
    let dir = temp_vault_dir("luxtts_wire");
    let vault = VoiceCloneVault::open(&dir).unwrap();
    let baritone = synth_speaker(16_000, 4.0, 115.0, [440.0, 1160.0, 2380.0], 2.1, 0.4);
    let profile = vault
        .enroll_from_wav(
            &wav_pcm16(&baritone, 16_000),
            EnrollOptions::consented("Baritone Vault").with_transcript("Hello from the vault."),
        )
        .unwrap();

    assert_eq!(vault.resolve_reference_wav("Baritone Vault", 48_000).unwrap(), profile.wav_48k_path);
    assert_eq!(vault.resolve_reference_wav(&profile.id, 24_000).unwrap(), profile.wav_24k_path);

    let cfg = LuxTtsConfig {
        clone_profile: Some("Baritone Vault".into()),
        clone_vault_dir: Some(dir.clone()),
        ..LuxTtsConfig::default()
    };
    let resolved = LuxTts::resolve_prompt_from_config(&cfg).unwrap().unwrap();
    assert_eq!(resolved.transcript.as_deref(), Some("Hello from the vault."));
    assert!(resolved.duration_secs >= 3.0);

    let speech = LuxTts::synthesize_with_vault_profile(
        &cfg,
        &vault,
        "Baritone Vault",
        "Zero shot voice cloning at forty eight kilohertz.",
        Manner::default(),
        |latent, _t, guidance, speaker, _frames| {
            let bias = speaker[0] * 0.2 * guidance;
            latent.iter().map(|&x| -0.5 * x + bias).collect()
        },
        |_latent, frames| {
            (0..frames * LUXTTS_FRAME_SAMPLES)
                .map(|i| 0.2 * (TAU * 115.0 * i as f32 / LUXTTS_RATE as f32).sin())
                .collect()
        },
    )
    .unwrap();
    assert_eq!(speech.rate, 48_000);
    assert!(speech.sound.len() >= 24_000);
    assert_eq!(VoicePrompt::from_vault(&vault, &profile.id, None).unwrap().embedding, resolved.embedding);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bench_voice_clone_vault_quality_and_latency() {
    let dir = temp_vault_dir("bench");
    let vault = VoiceCloneVault::open(&dir).unwrap();

    let bar_a = pad_silence(&synth_speaker(48_000, 4.2, 115.0, [440.0, 1160.0, 2380.0], 2.2, 0.2), 48_000, 0.5, 0.5);
    let bar_b = pad_silence(&synth_speaker(24_000, 4.4, 118.0, [450.0, 1180.0, 2410.0], 2.5, 1.4), 24_000, 0.4, 0.6);
    let sop_a = pad_silence(&synth_speaker(48_000, 4.2, 225.0, [720.0, 2080.0, 3180.0], 2.7, 0.9), 48_000, 0.5, 0.5);
    let bar_16k = pad_silence(&synth_speaker(16_000, 4.2, 115.0, [440.0, 1160.0, 2380.0], 2.2, 0.6), 16_000, 0.6, 0.5);
    let bar_noisy = mix_at_snr_db(&bar_16k, 16_000, 5.0, 0x507a_f411);

    let (w_ba, w_bb, w_sa, w_n) = (
        wav_pcm16(&bar_a, 48_000),
        wav_pcm16(&bar_b, 24_000),
        wav_pcm16(&sop_a, 48_000),
        wav_pcm16(&bar_noisy, 16_000),
    );
    let enroll_timed = |wav: &[u8], name: &str| {
        let t = Instant::now();
        let p = vault.enroll_from_wav(wav, EnrollOptions::consented(name)).unwrap();
        (p, t.elapsed().as_secs_f64() * 1_000.0)
    };
    let (prof_ba, lat_ba) = enroll_timed(&w_ba, "Male Baritone A");
    let (prof_bb, lat_bb) = enroll_timed(&w_bb, "Male Baritone B");
    let (prof_sop, lat_sop) = enroll_timed(&w_sa, "Female Soprano");
    let (prof_noisy, lat_noisy) = enroll_timed(&w_n, "Baritone Noisy 5dB");

    assert!(prof_noisy.denoised);
    assert!(prof_noisy.snr_gain_db >= 8.0, "snr_gain={:.2}", prof_noisy.snr_gain_db);
    assert!(prof_noisy.snr_db >= MIN_SPEECH_SNR_DB, "post_snr={:.2}", prof_noisy.snr_db);

    let sim_same_clean = VoiceCloneVault::speaker_similarity(&prof_ba.fingerprint, &prof_bb.fingerprint);
    let sim_same_noisy = VoiceCloneVault::speaker_similarity(&prof_ba.fingerprint, &prof_noisy.fingerprint);
    let sim_cross_mf = VoiceCloneVault::speaker_similarity(&prof_ba.fingerprint, &prof_sop.fingerprint);
    let sim_cross_noisy = VoiceCloneVault::speaker_similarity(&prof_noisy.fingerprint, &prof_sop.fingerprint);
    assert!(sim_same_clean >= 0.90, "same clean={sim_same_clean:.4}");
    assert!(sim_same_noisy >= 0.90, "same noisy={sim_same_noisy:.4}");
    assert!(sim_cross_mf < 0.70, "cross M/F={sim_cross_mf:.4}");
    assert!(sim_cross_noisy < 0.70, "cross noisy={sim_cross_noisy:.4}");

    let all = [&prof_ba, &prof_bb, &prof_sop, &prof_noisy];
    let max_rms_err = all.iter().map(|p| (p.rms_dbfs - TARGET_RMS_DBFS).abs()).fold(0.0f32, f32::max);
    let max_tp = all.iter().map(|p| p.true_peak_dbfs).fold(f32::NEG_INFINITY, f32::max);
    assert!(max_rms_err < 0.25 && max_tp <= TRUE_PEAK_CEILING_DBFS + 0.01);

    let clipped: Vec<f32> = bar_16k.iter().map(|&s| (s * 18.0).clamp(-1.0, 1.0)).collect();
    let pure_noise: Vec<f32> = synth_fan_noise(16_000, 64_000, 777).into_iter().map(|s| s * 0.12).collect();
    let gate_checks = [
        vault.enroll_from_wav(&w_ba, EnrollOptions::consented("Gate Clean Dedup")).is_ok(),
        vault.enroll_from_wav(&w_ba, EnrollOptions { name: "Gate Unconsented".into(), consent_confirmed: false, transcript: None }).is_err(),
        vault.enroll_from_pcm(&synth_speaker(16_000, 1.2, 115.0, [440.0, 1160.0, 2380.0], 2.2, 0.1), 16_000, 1, EnrollOptions::consented("Gate Short")).is_err(),
        vault.enroll_from_pcm(&clipped, 16_000, 1, EnrollOptions::consented("Gate Clipped")).is_err(),
        vault.enroll_from_pcm(&vec![0.0f32; 48_000], 16_000, 1, EnrollOptions::consented("Gate Silent")).is_err(),
        vault.enroll_from_pcm(&pure_noise, 16_000, 1, EnrollOptions::consented("Gate Noise")).is_err(),
    ];
    let gate_pass = gate_checks.iter().filter(|&&ok| ok).count();
    assert_eq!(gate_pass, gate_checks.len());

    let mean_lat = (lat_ba + lat_bb + lat_sop + lat_noisy) / 4.0;
    let margin = sim_same_clean.min(sim_same_noisy) - sim_cross_mf.max(sim_cross_noisy);
    println!("\n+--------------------------------------+----------------------------------------------+");
    println!("| Pure-Rust Voice Clone Vault Benchmark (48 kHz LuxTTS + 24 kHz Qwen3-TTS, Apache-2.0)|");
    println!("+--------------------------------------+----------------------------------------------+");
    println!("| Denoise SNR Gain (5 dB fan noise)    | +{:<6.2} dB (post SNR {:>5.2} dB)              |", prof_noisy.snr_gain_db, prof_noisy.snr_db);
    println!("| RMS Normalization Accuracy (-18 dBFS)| max err {:<5.3} dB (true peak {:>6.2} dBFS)    |", max_rms_err, max_tp);
    println!("| Dual-Rate Enroll Latency (48k + 24k) | mean {:>5.1} ms (clean {:>5.1} ms, noisy {:>5.1} ms)|", mean_lat, lat_ba, lat_noisy);
    println!("| Same-Speaker Cosine (clean / noisy)  | {:.4} / {:.4} (gate >= 0.90)               |", sim_same_clean, sim_same_noisy);
    println!("| Cross-Speaker Cosine (M vs F / noisy)| {:.4} / {:.4} (gate <  0.70)               |", sim_cross_mf, sim_cross_noisy);
    println!("| Speaker Separation Margin            | +{:<6.4} (F0 M={:.1} Hz, F={:.1} Hz)       |", margin, prof_ba.f0_hz, prof_sop.f0_hz);
    println!("| Consent & Quality Gate Accuracy      | {}/{} ({:.1}%)                                 |", gate_pass, gate_checks.len(), gate_pass as f64 / gate_checks.len() as f64 * 100.0);
    println!("+--------------------------------------+----------------------------------------------+");
    let _ = fs::remove_dir_all(&dir);
}
