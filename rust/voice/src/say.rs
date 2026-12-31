//! Text to speech. Supertonic 3 (OpenRAIL-M) reads English, French, Korean,
//! Polish and Spanish from the letters; Kokoro 82M (Apache-2.0) reads Chinese
//! from its pronunciation list. One reply may be in any of them, whatever
//! language was chosen.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{anyhow, bail, Context, Result};
use rten::{Model, NodeId, Value, ValueOrView};
use rten_tensor::{prelude::*, NdTensor, Tensor};
use unicode_normalization::UnicodeNormalization;

use crate::{mel::resample, Language};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Manner {
    /// Which of the voices: 0 to 9.
    pub voice: usize,
    /// 1.0 is as the voice speaks; 0.7 to 2.0.
    pub speed: f32,
}

impl Default for Manner {
    fn default() -> Self {
        Manner {
            voice: 0,
            speed: 1.0,
        }
    }
}

pub const VOICES: usize = 10;

/// Sound ready to play.
pub struct Speech {
    pub sound: Vec<f32>,
    pub rate: u32,
}

pub struct Mouth {
    letters: Supertonic,
    /// The Mandarin voice, loaded when first needed.
    mandarin: OnceLock<std::result::Result<Kokoro, String>>,
    folder: PathBuf,
}

impl Mouth {
    /// Loads what `language` needs; the other voices wait until a reply asks.
    pub fn new(models: &Path, language: Language) -> Result<Self> {
        let mouth = Mouth {
            letters: Supertonic::new(&models.join("supertonic3"))?,
            mandarin: OnceLock::new(),
            folder: models.join("kokoro"),
        };
        if language == Language::Zh {
            mouth.mandarin()?;
        }
        Ok(mouth)
    }

    fn mandarin(&self) -> Result<&Kokoro> {
        self.mandarin
            .get_or_init(|| Kokoro::new(&self.folder).map_err(|e| format!("{e:#}")))
            .as_ref()
            .map_err(|e| anyhow!("{e}"))
    }

    /// One sentence or a few in `language`, as sound.
    pub fn say(&self, text: &str, language: Language, manner: Manner) -> Result<Speech> {
        if manner.voice >= VOICES {
            bail!("there is no voice {}", manner.voice);
        }
        if !(0.7..=2.0).contains(&manner.speed) {
            bail!("speed is from 0.7 to 2.0");
        }
        if language != Language::Zh {
            return self.letters.say(text, language, manner);
        }
        // Mandarin, with the English voice for what is in Latin letters.
        let mandarin = self.mandarin()?;
        let mut sound = Vec::new();
        for (latin, run) in runs(text) {
            if latin {
                let speech = self.letters.say(&run, Language::En, manner)?;
                sound.extend(resample(&speech.sound, speech.rate, KOKORO_RATE));
            } else {
                sound.extend(mandarin.say(&run, manner)?.sound);
            }
        }
        Ok(Speech {
            sound,
            rate: KOKORO_RATE,
        })
    }
}

/// Splits at sentence ends, so speaking can begin after the first.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut one = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        one.push(c);
        let ends = matches!(c, '。' | '！' | '？' | '\n')
            || (matches!(c, '.' | '!' | '?')
                && chars.peek().is_none_or(|n| n.is_whitespace())
                && !(c == '.' && abbreviated(&one)));
        if ends || (one.len() > 240 && c.is_whitespace()) {
            out.push(std::mem::take(&mut one));
        }
    }
    out.push(one);
    out.iter()
        .map(|s| s.trim().to_string())
        .filter(|s| s.chars().any(char::is_alphanumeric))
        .collect()
}

/// Whether the full stop closing `text` belongs to its last word: "Dr.", "e.g.",
/// "U.S.".
fn abbreviated(text: &str) -> bool {
    let word = text[..text.len() - 1]
        .rsplit(|c: char| !(c.is_ascii_alphabetic() || c == '.'))
        .next()
        .unwrap_or_default();
    matches!(word, "Dr" | "Mr" | "Mrs" | "Ms" | "Prof" | "St" | "vs")
        || (word.contains('.') && word.split('.').all(|part| part.len() == 1))
}

/// Text in order, in runs the Mandarin voice can say (false) and runs in Latin
/// letters that it cannot (true).
fn runs(text: &str) -> Vec<(bool, String)> {
    let latin = |c: char| c.is_alphabetic() && u32::from(c) < 0x2e80;
    let mut runs: Vec<(bool, String)> = Vec::new();
    for c in text.chars() {
        let inside = runs.last().is_some_and(|(is, _)| *is)
            && (c.is_ascii_digit() || " .@_-'+&/".contains(c));
        let is = latin(c) || inside;
        match runs.last_mut() {
            Some((last, run)) if *last == is => run.push(c),
            _ => runs.push((is, c.to_string())),
        }
    }
    runs.retain(|(_, run)| run.chars().any(char::is_alphanumeric));
    runs
}

/// Flow-matching steps: more is smoother and slower.
const STEPS: usize = 5;
const CHUNK: usize = 512 * 6;
const LATENT: usize = 24 * 6;

pub struct Supertonic {
    duration: Model,
    text: Model,
    field: Model,
    vocoder: Model,
    /// Character to model id; negative where the model has none.
    index: Vec<i32>,
    style: Vec<f32>,
    pace: Vec<f32>,
}

fn node(model: &Model, name: &str) -> Result<NodeId> {
    model
        .node_id(name)
        .with_context(|| format!("the model has no `{name}`"))
}

fn words32(bytes: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    bytes.as_chunks::<4>().0.iter().copied()
}

impl Supertonic {
    pub fn new(dir: &Path) -> Result<Self> {
        let index = fs::read(dir.join("unicode_indexer.bin")).context("unicode_indexer.bin")?;
        let index = words32(&index).map(i32::from_le_bytes).collect();
        // Two shapes of three 64-bit sizes, then the two blocks of floats.
        let voices = fs::read(dir.join("voice.bin")).context("voice.bin")?;
        let values: Vec<f32> = words32(voices.get(48..).context("voice.bin is short")?)
            .map(f32::from_le_bytes)
            .collect();
        if values.len() != VOICES * (50 * 256 + 8 * 16) {
            bail!("voice.bin is not the ten voices");
        }
        let (style, pace) = values.split_at(VOICES * 50 * 256);
        Ok(Supertonic {
            duration: crate::load(&dir.join("duration_predictor.int8.onnx"))?,
            text: crate::load(&dir.join("text_encoder.int8.onnx"))?,
            field: crate::load(&dir.join("vector_estimator.int8.onnx"))?,
            vocoder: crate::load(&dir.join("vocoder.int8.onnx"))?,
            index,
            style: style.to_vec(),
            pace: pace.to_vec(),
        })
    }

    fn ids(&self, text: &str, language: Language) -> Vec<i32> {
        let mut text = text.trim().to_string();
        if !text.ends_with(['.', '!', '?', ',', ';', ':']) {
            text.push('.');
        }
        format!("<{0}>{text}</{0}>", language.code())
            .nfkd()
            .filter_map(|c| self.index.get(c as usize).copied())
            .filter(|&id| id >= 0)
            .collect()
    }

    /// Noise from a fixed generator, so the same words sound the same.
    fn noise(count: usize) -> Vec<f32> {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut uniform = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            ((seed >> 40) as f32 + 0.5) / (1u32 << 24) as f32
        };
        (0..count)
            .map(|_| {
                let (a, b) = (uniform(), uniform());
                (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
            })
            .collect()
    }

    fn say(&self, text: &str, language: Language, manner: Manner) -> Result<Speech> {
        let ids = self.ids(text, language);
        let t = ids.len();
        let ids = NdTensor::from_data([1, t], ids);
        let mask = NdTensor::from_data([1, 1, t], vec![1.0f32; t]);
        let pace = NdTensor::from_data([1, 8, 16], self.pace[manner.voice * 128..][..128].to_vec());
        let style = NdTensor::from_data(
            [1, 50, 256],
            self.style[manner.voice * 12800..][..12800].to_vec(),
        );
        let d = &self.duration;
        let [seconds] = d.run_n(
            vec![
                (node(d, "text_ids")?, ids.view().into()),
                (node(d, "style_dp")?, pace.into()),
                (node(d, "text_mask")?, mask.view().into()),
            ],
            [node(d, "duration")?],
            None,
        )?;
        let seconds: Tensor<f32> = seconds.try_into()?;
        let seconds = seconds.iter().next().copied().unwrap_or(0.0) / manner.speed;
        let length = ((seconds * 44_100.0) as usize).div_ceil(CHUNK).max(1);

        let e = &self.text;
        let [encoded] = e.run_n(
            vec![
                (node(e, "text_ids")?, ids.view().into()),
                (node(e, "style_ttl")?, style.view().into()),
                (node(e, "text_mask")?, mask.view().into()),
            ],
            [node(e, "text_emb")?],
            None,
        )?;

        let f = &self.field;
        let mut latent: Value =
            NdTensor::from_data([1, LATENT, length], Self::noise(LATENT * length)).into();
        let latent_mask = NdTensor::from_data([1, 1, length], vec![1.0f32; length]);
        for step in 0..STEPS {
            let current = NdTensor::from_data([1], vec![step as f32]);
            let total = NdTensor::from_data([1], vec![STEPS as f32]);
            let [next] = f.run_n(
                vec![
                    (node(f, "noisy_latent")?, ValueOrView::from(&latent)),
                    (node(f, "text_emb")?, ValueOrView::from(&encoded)),
                    (node(f, "style_ttl")?, style.view().into()),
                    (node(f, "latent_mask")?, latent_mask.view().into()),
                    (node(f, "text_mask")?, mask.view().into()),
                    (node(f, "current_step")?, current.into()),
                    (node(f, "total_step")?, total.into()),
                ],
                [node(f, "denoised_latent")?],
                None,
            )?;
            latent = next;
        }
        let v = &self.vocoder;
        let [wave] = v.run_n(
            vec![(node(v, "latent")?, ValueOrView::from(&latent))],
            [node(v, "wav_tts")?],
            None,
        )?;
        let wave: Tensor<f32> = wave.try_into()?;
        let mut sound = wave.to_vec();
        sound.truncate((seconds * 44_100.0) as usize);
        Ok(Speech {
            sound,
            rate: 44_100,
        })
    }
}

/// The Mandarin voices inside Kokoro's voice file.
const MANDARIN: [usize; 8] = [45, 46, 47, 48, 49, 50, 51, 52];
const KOKORO_VOICES: usize = 54;
const LONGEST: usize = 510;
const KOKORO_RATE: u32 = 24_000;

pub struct Kokoro {
    model: Model,
    symbols: HashMap<String, i32>,
    lexicon: HashMap<String, Vec<i32>>,
    voices: Vec<f32>,
}

impl Kokoro {
    pub fn new(dir: &Path) -> Result<Self> {
        let tokens = fs::read_to_string(dir.join("tokens.txt")).context("tokens.txt")?;
        let symbols: HashMap<String, i32> = tokens
            .lines()
            .filter_map(|l| l.rsplit_once(' '))
            .filter_map(|(s, i)| Some((s.to_string(), i.parse().ok()?)))
            .collect();
        let list = fs::read_to_string(dir.join("lexicon-zh.txt")).context("lexicon-zh.txt")?;
        let lexicon = list
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(word, sounds)| {
                let ids = sounds
                    .split_whitespace()
                    .filter_map(|s| symbols.get(s).copied())
                    .collect();
                (word.to_string(), ids)
            })
            .collect();
        let voices = fs::read(dir.join("voices.bin")).context("voices.bin")?;
        let voices: Vec<f32> = words32(&voices).map(f32::from_le_bytes).collect();
        if voices.len() != KOKORO_VOICES * LONGEST * 256 {
            bail!("voices.bin is not the expected voices");
        }
        Ok(Kokoro {
            model: crate::load(&dir.join("model.onnx"))?,
            symbols,
            lexicon,
            voices,
        })
    }

    /// Longest words first from the pronunciation list. Digits are read one by
    /// one; anything with no entry is left out.
    fn ids(&self, text: &str) -> Vec<i32> {
        let chars: Vec<char> = text
            .chars()
            .map(|c| match c.to_digit(10) {
                Some(d) => ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'][d as usize],
                None => c,
            })
            .collect();
        let mut ids = Vec::new();
        let mut at = 0;
        while at < chars.len() {
            let found = (1..=8.min(chars.len() - at)).rev().find_map(|n| {
                let word: String = chars[at..at + n].iter().collect();
                self.lexicon.get(&word).map(|ids| (n, ids))
            });
            match found {
                Some((n, sounds)) => {
                    ids.extend(sounds);
                    at += n;
                }
                None => {
                    let mark = match chars[at] {
                        '，' | '、' => ",",
                        '。' => ".",
                        '！' => "!",
                        '？' => "?",
                        _ => "",
                    };
                    ids.extend(self.symbols.get(mark));
                    at += 1;
                }
            }
        }
        ids
    }

    fn say(&self, text: &str, manner: Manner) -> Result<Speech> {
        let mut ids = self.ids(text);
        ids.truncate(LONGEST - 1);
        if ids.is_empty() {
            bail!("the Chinese voice cannot pronounce any of that");
        }
        let voice = MANDARIN[manner.voice % MANDARIN.len()];
        let style = self.voices[(voice * LONGEST + ids.len()) * 256..][..256].to_vec();
        let mut tokens = vec![0];
        tokens.extend(ids);
        tokens.push(0);
        let m = &self.model;
        let [wave] = m.run_n(
            vec![
                (
                    node(m, "tokens")?,
                    NdTensor::from_data([1, tokens.len()], tokens).into(),
                ),
                (
                    node(m, "style")?,
                    NdTensor::from_data([1, 256], style).into(),
                ),
                (
                    node(m, "speed")?,
                    NdTensor::from_data([1], vec![manner.speed]).into(),
                ),
            ],
            [m.output_ids()[0]],
            None,
        )?;
        let wave: Tensor<f32> = wave.try_into()?;
        Ok(Speech {
            sound: wave.to_vec(),
            rate: KOKORO_RATE,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_split_at_sentence_ends() {
        assert_eq!(
            sentences("Done. I opened version 2.5 for you! Anything else?"),
            ["Done.", "I opened version 2.5 for you!", "Anything else?"]
        );
        assert_eq!(sentences("好的。已经打开。"), ["好的。", "已经打开。"]);
        assert!(sentences("  ...  ").is_empty());
    }
}
