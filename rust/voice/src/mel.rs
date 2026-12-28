//! Sound to the features each model was trained on, and resampling.

use std::sync::Arc;

use rustfft::{num_complex::Complex32, Fft, FftPlanner};

/// Resamples a stream by windowed sinc, cutting at the lower of the two Nyquists.
pub struct Resampler {
    ratio: f64,
    held: Vec<f32>,
    /// Where the next output sample sits, in samples of `held`.
    at: f64,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Resampler {
            ratio: f64::from(to) / f64::from(from),
            held: Vec::new(),
            at: 0.0,
        }
    }

    /// Takes the next of the stream and returns what can be made of it so far.
    pub fn push(&mut self, input: &[f32]) -> Vec<f32> {
        if self.ratio == 1.0 {
            return input.to_vec();
        }
        self.held.extend_from_slice(input);
        self.take(false)
    }

    fn take(&mut self, last: bool) -> Vec<f32> {
        const TAPS: f64 = 16.0;
        let cut = self.ratio.min(1.0);
        let half = TAPS / cut;
        let len = self.held.len() as f64;
        let mut out = Vec::new();
        while self.at < len && (last || self.at + half < len) {
            let at = self.at;
            let low = (at - half).ceil().max(0.0) as usize;
            let high = ((at + half).floor() as usize).min(self.held.len() - 1);
            let mut sum = 0.0;
            for (n, sample) in self.held.iter().enumerate().take(high + 1).skip(low) {
                let x = n as f64 - at;
                let sinc = if x == 0.0 {
                    1.0
                } else {
                    let a = std::f64::consts::PI * x * cut;
                    a.sin() / a
                };
                let window = 0.5 + 0.5 * (std::f64::consts::PI * x / half).cos();
                sum += f64::from(*sample) * sinc * window * cut;
            }
            out.push(sum as f32);
            self.at += 1.0 / self.ratio;
        }
        let done = ((self.at - half).floor().max(0.0) as usize).min(self.held.len());
        self.held.drain(..done);
        self.at -= done as f64;
        out
    }
}

/// Resamples a whole recording.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    let mut resampler = Resampler::new(from, to);
    let mut out = resampler.push(input);
    if from != to {
        out.extend(resampler.take(true));
    }
    out
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// NeMo: pre-emphasis, symmetric window, each bin normalised over time.
    Nemo,
    /// Whisper: reflected edges, log10 clamped to 8 under the loudest.
    Whisper,
    /// Kaldi: DC removed per frame, pre-emphasis, povey window, 20 to 7600 Hz.
    Kaldi,
}

pub(crate) struct Mel {
    kind: Kind,
    bins: usize,
    window: Vec<f32>,
    size: usize,
    fft: Arc<dyn Fft<f32>>,
    /// Per mel bin: the first FFT bin it covers and the weights from there.
    bank: Vec<(usize, Vec<f32>)>,
}

const HOP: usize = 160;
const SR: f32 = 16_000.0;

fn slaney(hz: f32) -> f32 {
    if hz < 1000.0 {
        3.0 * hz / 200.0
    } else {
        15.0 + 27.0 * (hz / 1000.0).ln() / 6.4f32.ln()
    }
}

fn unslaney(mel: f32) -> f32 {
    if mel < 15.0 {
        200.0 * mel / 3.0
    } else {
        1000.0 * ((mel - 15.0) * 6.4f32.ln() / 27.0).exp()
    }
}

fn htk(hz: f32) -> f32 {
    1127.0 * (1.0 + hz / 700.0).ln()
}

fn bank(kind: Kind, bins: usize, size: usize) -> Vec<(usize, Vec<f32>)> {
    let freqs = size / 2 + 1;
    let kaldi = matches!(kind, Kind::Kaldi);
    let (low, high) = if kaldi {
        (htk(20.0), htk(7600.0))
    } else {
        (slaney(0.0), slaney(SR / 2.0))
    };
    let points: Vec<f32> = (0..bins + 2)
        .map(|i| low + (high - low) * i as f32 / (bins + 1) as f32)
        .collect();
    (0..bins)
        .map(|m| {
            let (l, c, r) = (points[m], points[m + 1], points[m + 2]);
            let weights: Vec<f32> = (0..freqs)
                .map(|k| {
                    let hz = k as f32 * SR / size as f32;
                    if kaldi {
                        let mel = htk(hz);
                        ((mel - l) / (c - l)).min((r - mel) / (r - c)).max(0.0)
                    } else {
                        let (l, c, r) = (unslaney(l), unslaney(c), unslaney(r));
                        ((hz - l) / (c - l)).min((r - hz) / (r - c)).max(0.0) * 2.0 / (r - l)
                    }
                })
                .collect();
            let first = weights.iter().position(|w| *w > 0.0).unwrap_or(0);
            let last = weights
                .iter()
                .rposition(|w| *w > 0.0)
                .map_or(first, |i| i + 1);
            (first, weights[first..last].to_vec())
        })
        .collect()
}

impl Mel {
    pub(crate) fn new(kind: Kind, bins: usize) -> Self {
        let (width, size) = match kind {
            Kind::Whisper => (400, 400),
            _ => (400, 512),
        };
        let hann = |n: usize, period: usize| {
            0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / period as f32).cos()
        };
        let window = (0..width)
            .map(|n| match kind {
                Kind::Nemo => hann(n, width - 1),
                Kind::Whisper => hann(n, width),
                Kind::Kaldi => hann(n, width - 1).powf(0.85),
            })
            .collect();
        Mel {
            kind,
            bins,
            window,
            size,
            fft: FftPlanner::new().plan_fft_forward(size),
            bank: bank(kind, bins, size),
        }
    }

    /// `(frames, values)` with `values[bin * frames + frame]`.
    pub(crate) fn features(&self, sound: &[f32]) -> (usize, Vec<f32>) {
        let width = self.window.len();
        let emphasised;
        let sound = match self.kind {
            Kind::Nemo => {
                emphasised = std::iter::once(*sound.first().unwrap_or(&0.0))
                    .chain(sound.windows(2).map(|w| w[1] - 0.97 * w[0]))
                    .collect::<Vec<_>>();
                &emphasised[..]
            }
            _ => sound,
        };
        let frames = match self.kind {
            Kind::Nemo => sound.len() / HOP + 1,
            Kind::Whisper => sound.len() / HOP,
            Kind::Kaldi => (sound.len() + HOP / 2) / HOP,
        };
        let pad = self.size / 2;
        let len = sound.len() as isize;
        let at = |i: isize| -> f32 {
            if (0..len).contains(&i) {
                return sound[i as usize];
            }
            let reflected = match self.kind {
                Kind::Nemo => return 0.0,
                Kind::Whisper if i < 0 => -i,
                Kind::Whisper => 2 * len - 2 - i,
                Kind::Kaldi if i < 0 => -i - 1,
                Kind::Kaldi => 2 * len - 1 - i,
            };
            sound.get(reflected.max(0) as usize).copied().unwrap_or(0.0)
        };
        let mut out = vec![0.0; self.bins * frames];
        let mut buffer = vec![Complex32::default(); self.size];
        let mut frame = vec![0.0f32; width];
        for t in 0..frames {
            // The first sample of the window, and where it sits inside the FFT.
            let (start, offset) = match self.kind {
                Kind::Nemo => (
                    (t * HOP) as isize - (width / 2) as isize,
                    (self.size - width) / 2,
                ),
                Kind::Whisper => ((t * HOP) as isize - pad as isize, 0),
                Kind::Kaldi => ((t * HOP + HOP / 2) as isize - (width / 2) as isize, 0),
            };
            for (n, value) in frame.iter_mut().enumerate() {
                *value = at(start + n as isize);
            }
            if matches!(self.kind, Kind::Kaldi) {
                let mean = frame.iter().sum::<f32>() / width as f32;
                frame.iter_mut().for_each(|v| *v -= mean);
                for n in (1..width).rev() {
                    frame[n] -= 0.97 * frame[n - 1];
                }
                frame[0] -= 0.97 * frame[0];
            }
            buffer.fill(Complex32::default());
            for n in 0..width {
                buffer[offset + n].re = frame[n] * self.window[n];
            }
            self.fft.process(&mut buffer);
            for (m, (first, weights)) in self.bank.iter().enumerate() {
                let energy: f32 = weights
                    .iter()
                    .zip(&buffer[*first..])
                    .map(|(w, c)| w * c.norm_sqr())
                    .sum();
                out[m * frames + t] = energy;
            }
        }
        match self.kind {
            Kind::Nemo => {
                for row in out.chunks_mut(frames.max(1)) {
                    row.iter_mut().for_each(|v| *v = (*v + 2f32.powi(-24)).ln());
                    let mean = row.iter().sum::<f32>() / frames as f32;
                    let var = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>()
                        / (frames.max(2) - 1) as f32;
                    let scale = 1.0 / (var.sqrt() + 1e-5);
                    row.iter_mut().for_each(|v| *v = (*v - mean) * scale);
                }
            }
            Kind::Whisper => {
                out.iter_mut().for_each(|v| *v = v.max(1e-10).log10());
                let top = out.iter().copied().fold(f32::MIN, f32::max);
                out.iter_mut()
                    .for_each(|v| *v = (v.max(top - 8.0) + 4.0) / 4.0);
            }
            Kind::Kaldi => out.iter_mut().for_each(|v| *v = v.max(f32::EPSILON).ln()),
        }
        (frames, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, rate: u32, seconds: f32) -> Vec<f32> {
        (0..(rate as f32 * seconds) as usize)
            .map(|i| (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn resampling_keeps_a_tone_and_removes_what_would_alias() {
        let kept = resample(&tone(440.0, 48_000, 0.5), 48_000, 16_000);
        let energy = kept.iter().map(|v| v * v).sum::<f32>() / kept.len() as f32;
        assert!((energy - 0.5).abs() < 0.02, "{energy}");
        let gone = resample(&tone(12_000.0, 48_000, 0.5), 48_000, 16_000);
        let energy = gone.iter().map(|v| v * v).sum::<f32>() / gone.len() as f32;
        assert!(energy < 0.01, "{energy}");
    }

    #[test]
    fn a_stream_in_pieces_is_the_recording_resampled() {
        let sound = tone(440.0, 48_000, 0.3);
        let whole = resample(&sound, 48_000, 16_000);
        let mut resampler = Resampler::new(48_000, 16_000);
        let pieces: Vec<f32> = sound.chunks(331).flat_map(|c| resampler.push(c)).collect();
        assert!(pieces.len() + 32 > whole.len());
        assert!(pieces.iter().zip(&whole).all(|(a, b)| (a - b).abs() < 1e-4));
    }

    #[test]
    fn a_tone_lands_in_its_mel_bin() {
        for kind in [Kind::Nemo, Kind::Whisper, Kind::Kaldi] {
            let mel = Mel::new(kind, 80);
            let mut sound = vec![0.0; 8000];
            sound.extend(tone(1000.0, 16_000, 0.5));
            let (frames, values) = mel.features(&sound);
            let loudest = (0..80)
                .max_by(|a, b| {
                    let v = |m: usize| values[m * frames + frames - 10];
                    let silent = |m: usize| values[m * frames + 10];
                    (v(*a) - silent(*a)).total_cmp(&(v(*b) - silent(*b)))
                })
                .unwrap();
            assert!((20..40).contains(&loudest), "{loudest}");
        }
    }
}
