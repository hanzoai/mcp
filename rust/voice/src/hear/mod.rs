//! Speech to text across SOTA local, platform, and loopback ASR engines.

pub mod cohere;
pub mod parakeet;
pub mod qwen;
pub mod tinyasr;
pub mod whisper;
#[cfg(target_os = "macos")]
pub mod apple;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rten::{Model, NodeId, RunOptions};

use crate::{words::plain, Language, RATE};

pub use cohere::CohereTranscribe;
pub use parakeet::Parakeet;
pub use qwen::Qwen3Asr;
pub use tinyasr::TinyAsr;
pub use whisper::Whisper;
#[cfg(target_os = "macos")]
pub use apple::AppleSpeech;

/// Selectable speech-recognition backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EarKind {
    /// Parakeet TDT v3 for Latin languages and Whisper large-v3-turbo for Chinese/Korean.
    #[default]
    Auto,
    Parakeet,
    TinyAsr,
    CohereTranscribe,
    #[cfg(target_os = "macos")]
    AppleSpeech,
    Whisper,
    Qwen3Asr,
}

/// Configuration for opening an [`Ear`] backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarConfig {
    pub kind: EarKind,
    pub models: PathBuf,
    pub language: Language,
    pub asr_url: Option<String>,
}

/// How much a token that goes on spelling a known name is favoured, in logits.
pub(crate) const BIAS: f32 = 2.5;
/// Edge silence padding (~250 ms at 16 kHz) added around speech clips so edge
/// phonemes like short "stop" commands are preserved cleanly across ASR engines.
pub(crate) const EDGE_PAD_SAMPLES: usize = RATE as usize / 4;
/// Clips shorter than 1.5 s use non-VAD direct decoding in engines like TinyASR.
pub(crate) const SHORT_CLIP_SAMPLES: usize = (RATE as usize * 3) / 2;

pub enum Ear {
    Parakeet(Box<Parakeet>),
    TinyAsr(Box<TinyAsr>),
    CohereTranscribe(Box<CohereTranscribe>),
    #[cfg(target_os = "macos")]
    AppleSpeech(Box<AppleSpeech>),
    Whisper(Box<Whisper>),
    Qwen3Asr(Box<Qwen3Asr>),
}

impl Ear {
    /// Loads the default model for `language` from `models` (`EarKind::Auto`).
    pub fn new(models: &Path, language: Language) -> Result<Self> {
        Self::open(EarConfig {
            kind: EarKind::Auto,
            models: models.to_path_buf(),
            language,
            asr_url: None,
        })
    }

    /// Loads the configured ASR engine.
    pub fn open(config: EarConfig) -> Result<Self> {
        let kind = match config.kind {
            EarKind::Auto => match config.language {
                Language::Zh | Language::Ko => EarKind::Whisper,
                _ => EarKind::Parakeet,
            },
            other => other,
        };
        Ok(match kind {
            EarKind::Auto => unreachable!(),
            EarKind::Parakeet => Ear::Parakeet(Box::new(Parakeet::new(&config.models.join("parakeet"))?)),
            EarKind::TinyAsr => {
                let dir = config.models.join("tinyasr");
                let path = if dir.exists() { dir } else { config.models.clone() };
                Ear::TinyAsr(Box::new(TinyAsr::new(&path, config.language)?))
            }
            EarKind::CohereTranscribe => Ear::CohereTranscribe(Box::new(CohereTranscribe::new(
                &config.models.join("cohere"),
            )?)),
            #[cfg(target_os = "macos")]
            EarKind::AppleSpeech => Ear::AppleSpeech(Box::new(AppleSpeech::new(config.language)?)),
            EarKind::Whisper => {
                Ear::Whisper(Box::new(Whisper::new(&config.models.join("whisper"), config.language)?))
            }
            EarKind::Qwen3Asr => Ear::Qwen3Asr(Box::new(Qwen3Asr::new(
                config.asr_url.as_deref(),
                config.language,
            )?)),
        })
    }

    /// Active engine variant.
    pub fn kind(&self) -> EarKind {
        match self {
            Ear::Parakeet(_) => EarKind::Parakeet,
            Ear::TinyAsr(_) => EarKind::TinyAsr,
            Ear::CohereTranscribe(_) => EarKind::CohereTranscribe,
            #[cfg(target_os = "macos")]
            Ear::AppleSpeech(_) => EarKind::AppleSpeech,
            Ear::Whisper(_) => EarKind::Whisper,
            Ear::Qwen3Asr(_) => EarKind::Qwen3Asr,
        }
    }

    /// The words in 16 kHz `sound`, favouring `names`: the person's own words,
    /// app names and names on the screen.
    pub fn hear(&self, sound: &[f32], names: &[String]) -> Result<String> {
        match self {
            Ear::Parakeet(p) => p.hear(sound, names, || None),
            Ear::TinyAsr(t) => t.hear(sound, names),
            Ear::CohereTranscribe(c) => c.hear(sound, names, || None),
            #[cfg(target_os = "macos")]
            Ear::AppleSpeech(a) => a.hear(sound),
            Ear::Whisper(w) => w.hear(sound, names, || None),
            Ear::Qwen3Asr(q) => q.hear(sound, names),
        }
    }

    /// The words so far of someone still speaking, on one thread of its own.
    pub(crate) fn glance(&self, sound: &[f32], names: &[String]) -> Result<String> {
        match self {
            Ear::Parakeet(p) => p.hear(sound, names, crate::aside),
            Ear::TinyAsr(t) => t.hear(sound, names),
            Ear::CohereTranscribe(c) => c.hear(sound, names, crate::aside),
            #[cfg(target_os = "macos")]
            Ear::AppleSpeech(a) => a.hear(sound),
            Ear::Whisper(w) => w.hear(sound, names, crate::aside),
            Ear::Qwen3Asr(q) => q.hear(sound, names),
        }
    }
}

/// Pads `sound` with `EDGE_PAD_SAMPLES` (~250 ms) of leading and trailing zeros
/// when non-empty so CTC/TDT/Conformer encoders do not clip boundary phonemes.
pub fn edge_pad(sound: &[f32]) -> Vec<f32> {
    if sound.is_empty() {
        return Vec::new();
    }
    let mut padded = Vec::with_capacity(EDGE_PAD_SAMPLES * 2 + sound.len());
    padded.resize(EDGE_PAD_SAMPLES, 0.0);
    padded.extend_from_slice(sound);
    padded.resize(padded.len() + EDGE_PAD_SAMPLES, 0.0);
    padded
}

/// What each model run is given: which threads it takes.
pub(crate) type Threads = fn() -> Option<RunOptions>;

pub(crate) fn node(model: &Model, name: &str) -> Result<NodeId> {
    model
        .node_id(name)
        .with_context(|| format!("the model has no `{name}`"))
}

/// The names already spelled: lower case, one space apart.
pub(crate) struct Names(Vec<String>);

impl Names {
    pub(crate) fn new(names: &[String]) -> Self {
        Names(
            names
                .iter()
                .map(|n| plain(n))
                .filter(|n| n.chars().count() >= 3)
                .collect(),
        )
    }

    /// Whether `piece` after `text` goes further into one of the names, starting
    /// where a word starts.
    pub(crate) fn continues(&self, text: &str, piece: &str) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let new = format!("{text}{piece}").to_lowercase();
        let added = piece.to_lowercase().trim_start().len();
        if added == 0 {
            return false;
        }
        let starts = std::iter::once(0).chain(new.match_indices(' ').map(|(i, _)| i + 1));
        starts.into_iter().any(|start| {
            let tail = new[start..].trim_start();
            // Two letters of a name, or the piece would favour any first letter.
            tail.chars().count() >= 2
                && tail.len() >= added
                && self.0.iter().any(|name| name.starts_with(tail))
        })
    }
}

pub(crate) fn largest(values: &[f32]) -> usize {
    let mut best = 0;
    for (i, v) in values.iter().enumerate() {
        if *v > values[best] {
            best = i;
        }
    }
    best
}

/// The token to take: the likeliest, after favouring those that spell a name.
pub(crate) fn pick(
    logits: &[f32],
    blank: usize,
    names: &Names,
    text: &str,
    piece: impl Fn(usize) -> String,
) -> usize {
    let best = largest(logits);
    let top = logits[best];
    let mut chosen = (best, top);
    for (token, &logit) in logits.iter().enumerate() {
        if token != blank && logit + BIAS > chosen.1 && names.continues(text, &piece(token)) {
            chosen = (token, logit + BIAS);
        }
    }
    chosen.0
}

pub(crate) fn wav_pcm16(sound: &[f32], rate: u32) -> Vec<u8> {
    let data_bytes = (sound.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in sound {
        let s = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHA[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHA[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { ALPHA[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHA[(n & 0x3f) as usize] as char } else { '=' });
    }
    out
}

pub(crate) fn base64_decode(text: &str) -> Vec<u8> {
    let (mut out, mut held, mut bits) = (Vec::new(), 0u32, 0);
    for b in text.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => break,
        };
        held = (held << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_pad_adds_lead_and_trail_silence() {
        let raw = [0.25f32; 800];
        let padded = edge_pad(&raw);
        assert_eq!(padded.len(), EDGE_PAD_SAMPLES * 2 + raw.len());
        assert!(padded[..EDGE_PAD_SAMPLES].iter().all(|&s| s == 0.0));
        assert!(padded[EDGE_PAD_SAMPLES..EDGE_PAD_SAMPLES + raw.len()]
            .iter()
            .all(|&s| s == 0.25));
        assert!(padded[EDGE_PAD_SAMPLES + raw.len()..]
            .iter()
            .all(|&s| s == 0.0));
        assert!(edge_pad(&[]).is_empty());
    }
}
