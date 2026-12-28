//! Loudness, resampling and the microphone that was picked.

use std::sync::mpsc::channel;

use hanzo_voice::{
    mel::{resample, Resampler},
    mic::{level, Capture, Refusal, Signal},
};

#[test]
fn silence_and_bad_input_read_as_the_floor() {
    for sound in [0.0, 4.6e-8, f32::NAN] {
        assert_eq!(level(&[sound; 512]), -120.0, "{sound}");
    }
    assert_eq!(level(&[]), -120.0);
    assert!(level(&[5e-4; 512]) < -60.0);
}

#[test]
fn speech_reads_higher_the_louder_it_is() {
    let [quiet, normal, loud] = [0.01, 0.03, 0.15].map(|rms| level(&[rms; 512]));
    assert!(quiet < normal && normal < loud, "{quiet} {normal} {loud}");
    assert!((-45.0..-35.0).contains(&quiet) && loud > -20.0 && loud < 0.0);
}

#[test]
fn a_tone_keeps_its_level_and_length_at_every_rate() {
    for rate in [16_000u32, 24_000, 44_100, 48_000] {
        let tone: Vec<f32> = (0..rate)
            .map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin())
            .collect();
        let out = resample(&tone, rate, 16_000);
        assert!(out.len().abs_diff(16_000) < 250, "{rate} Hz: {}", out.len());
        let middle = &out[4000..12_000];
        let rms = (middle.iter().map(|v| v * v).sum::<f32>() / 8000.0).sqrt();
        assert!((rms - 0.3535).abs() < 0.01, "{rate} Hz: {rms}");
    }
}

#[test]
fn converted_sound_comes_out_at_its_time() {
    // A click in every tenth of a second at 48 kHz.
    let mut resampler = Resampler::new(48_000, 16_000);
    let mut out = Vec::new();
    for _ in 0..60 {
        let mut piece = vec![0.0; 4800];
        piece[2400] = 1.0;
        out.extend(resampler.push(&piece));
    }
    let clicks: Vec<usize> = (1..out.len() - 1)
        .filter(|&i| out[i] > 0.2 && out[i] >= out[i - 1] && out[i] > out[i + 1])
        .collect();
    assert!(clicks.len() >= 58, "{} clicks", clicks.len());
    assert!(clicks.windows(2).all(|w| w[1] - w[0] == 1600), "{clicks:?}");
    // What the converter keeps back is under two milliseconds.
    assert!(clicks[0].abs_diff(800) <= 32, "first at {}", clicks[0]);
}

#[test]
fn a_picked_microphone_that_is_not_there_is_never_swapped() {
    // Nothing is opened: no such device exists.
    for id in ["nothing:here", ""] {
        let (to, _from) = channel::<Signal>();
        let got = Capture::open(Some(id), to).err();
        assert_eq!(got, Some(Refusal::Unplugged), "{id:?}");
    }
}
