//! Text to speech across strict Apache-2.0 CPU defaults (Kokoro EN+ZH, LuxTTS
//! ZipVoice 4-step 48 kHz voice-cloning) and open multi-language / ONNX / local
//! neural backends.

pub mod chatterbox;
pub mod kokoro;
pub mod luxtts;
pub mod qwen;
pub mod supertonic;
pub mod tinyvoca;

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{anyhow, bail, Result};

use crate::{mel::resample, Language};

pub use chatterbox::Chatterbox;
pub use kokoro::{Kokoro, KOKORO_RATE};
pub use luxtts::{
    LuxTts, LuxTtsAsset, LuxTtsConfig, LuxTtsMetadata, VoicePrompt, LUXTTS_DEFAULT_STEPS,
    LUXTTS_LICENSE, LUXTTS_METADATA, LUXTTS_RATE,
};
pub use qwen::Qwen3Tts;
pub use supertonic::Supertonic;
pub use tinyvoca::TinyVoca;

/// Selectable text-to-speech synthesis backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouthKind {
    /// Strict Apache-2.0 CPU defaults: Kokoro-82M (EN+ZH) and LuxTTS 48 kHz when
    /// installed (or when a voice-cloning prompt is provided), with Supertonic 3
    /// for French, Korean, Polish, and Spanish.
    #[default]
    Auto,
    Kokoro,
    /// LuxTTS (ZipVoice 4-step distilled 48 kHz zero-shot voice-cloning TTS, Apache-2.0).
    LuxTts,
    Supertonic3,
    Chatterbox,
    Qwen3Tts,
    TinyVoca,
    System,
}

/// Configuration for opening a [`Mouth`] backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouthConfig {
    pub kind: MouthKind,
    pub models: PathBuf,
    pub language: Language,
    pub tts_url: Option<String>,
    /// Optional 3+ second reference WAV file for zero-shot voice cloning (`LuxTts`).
    pub voice_prompt: Option<PathBuf>,
}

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

pub(crate) enum Backend {
    Auto {
        kokoro: OnceLock<std::result::Result<Kokoro, String>>,
        luxtts: OnceLock<std::result::Result<LuxTts, String>>,
        supertonic: OnceLock<std::result::Result<Supertonic, String>>,
        kokoro_dir: PathBuf,
        luxtts_dir: PathBuf,
        supertonic_dir: PathBuf,
        voice_prompt: Option<PathBuf>,
    },
    Kokoro(Box<Kokoro>),
    LuxTts(Box<LuxTts>),
    Supertonic3(Box<Supertonic>),
    Chatterbox(Box<Chatterbox>),
    Qwen3Tts(Box<Qwen3Tts>),
    TinyVoca(Box<TinyVoca>),
    System,
}

pub struct Mouth {
    backend: Backend,
    kind: MouthKind,
}

impl Mouth {
    /// Loads what `language` needs under `MouthKind::Auto`; other voices wait
    /// until a reply asks.
    pub fn new(models: &Path, language: Language) -> Result<Self> {
        Self::open(MouthConfig {
            kind: MouthKind::Auto,
            models: models.to_path_buf(),
            language,
            tts_url: None,
            voice_prompt: None,
        })
    }

    /// Loads the configured TTS engine.
    pub fn open(config: MouthConfig) -> Result<Self> {
        let kokoro_dir = config.models.join("kokoro");
        let luxtts_dir = config.models.join(LUXTTS_METADATA.folder);
        let supertonic_dir = config.models.join("supertonic3");
        let backend = match config.kind {
            MouthKind::Auto => {
                let b = Backend::Auto {
                    kokoro: OnceLock::new(),
                    luxtts: OnceLock::new(),
                    supertonic: OnceLock::new(),
                    kokoro_dir,
                    luxtts_dir,
                    supertonic_dir,
                    voice_prompt: config.voice_prompt.clone(),
                };
                // Validate the primary Apache-2.0 voice for the chosen language at
                // startup so missing/corrupt model files fail immediately.
                match config.language {
                    Language::En | Language::Zh => {
                        if config.voice_prompt.is_some() {
                            if auto_luxtts(&b).is_err() {
                                let _ = auto_kokoro(&b)?;
                            }
                        } else if auto_kokoro(&b).is_err() {
                            let _ = auto_luxtts(&b)?;
                        }
                    }
                    _ => {
                        let _ = auto_supertonic(&b)?;
                    }
                }
                b
            }
            MouthKind::Kokoro => Backend::Kokoro(Box::new(Kokoro::new(&kokoro_dir)?)),
            MouthKind::LuxTts => {
                let lux_cfg = LuxTtsConfig {
                    prompt_wav: config.voice_prompt.clone(),
                    ..LuxTtsConfig::default()
                };
                Backend::LuxTts(Box::new(LuxTts::with_config(&luxtts_dir, lux_cfg)?))
            }
            MouthKind::Supertonic3 => Backend::Supertonic3(Box::new(Supertonic::new(&supertonic_dir)?)),
            MouthKind::Chatterbox => {
                Backend::Chatterbox(Box::new(Chatterbox::new(&config.models.join("chatterbox"))?))
            }
            MouthKind::Qwen3Tts => {
                Backend::Qwen3Tts(Box::new(Qwen3Tts::new(config.tts_url.as_deref())?))
            }
            MouthKind::TinyVoca => {
                Backend::TinyVoca(Box::new(TinyVoca::new(&config.models.join("tinyvoca"))?))
            }
            MouthKind::System => Backend::System,
        };
        Ok(Mouth {
            backend,
            kind: config.kind,
        })
    }

    pub fn kind(&self) -> MouthKind {
        self.kind
    }

    /// One sentence or a few in `language`, as sound.
    pub fn say(&self, text: &str, language: Language, manner: Manner) -> Result<Speech> {
        if manner.voice >= VOICES {
            bail!("there is no voice {}", manner.voice);
        }
        if !(0.7..=2.0).contains(&manner.speed) {
            bail!("speed is from 0.7 to 2.0");
        }
        match &self.backend {
            Backend::Kokoro(k) => k.say(text, language, manner),
            Backend::LuxTts(l) => l.say(text, language, manner),
            Backend::Supertonic3(s) => s.say(text, language, manner),
            Backend::Chatterbox(c) => c.say(text, language, manner),
            Backend::Qwen3Tts(q) => q.say(text, language, manner),
            Backend::TinyVoca(t) => t.say(text, language, manner),
            Backend::System => bail!("system voice is played by the OS speaker"),
            Backend::Auto { .. } => self.say_auto(text, language, manner),
        }
    }

    fn say_auto(&self, text: &str, language: Language, manner: Manner) -> Result<Speech> {
        let has_prompt = matches!(
            &self.backend,
            Backend::Auto {
                voice_prompt: Some(_),
                ..
            }
        );
        if matches!(language, Language::En) {
            if has_prompt {
                if let Ok(lux) = auto_luxtts(&self.backend) {
                    if let Ok(speech) = lux.say(text, Language::En, manner) {
                        return Ok(speech);
                    }
                }
            }
            if let Ok(kokoro) = auto_kokoro(&self.backend) {
                if let Ok(speech) = kokoro.say(text, Language::En, manner) {
                    return Ok(speech);
                }
            }
            if let Ok(lux) = auto_luxtts(&self.backend) {
                if let Ok(speech) = lux.say(text, Language::En, manner) {
                    return Ok(speech);
                }
            }
            return auto_supertonic(&self.backend)?.say(text, language, manner);
        }
        if language != Language::Zh {
            return auto_supertonic(&self.backend)?.say(text, language, manner);
        }
        let kokoro = auto_kokoro(&self.backend)?;
        let mut sound = Vec::new();
        for (latin, run) in runs(text) {
            if latin {
                if let Ok(speech) = kokoro.say(&run, Language::En, manner) {
                    sound.extend(speech.sound);
                } else {
                    let speech = auto_supertonic(&self.backend)?.say(&run, Language::En, manner)?;
                    sound.extend(resample(&speech.sound, speech.rate, KOKORO_RATE));
                }
            } else {
                sound.extend(kokoro.say(&run, Language::Zh, manner)?.sound);
            }
        }
        Ok(Speech {
            sound,
            rate: KOKORO_RATE,
        })
    }
}

fn auto_kokoro(backend: &Backend) -> Result<&Kokoro> {
    let Backend::Auto {
        kokoro, kokoro_dir, ..
    } = backend
    else {
        unreachable!()
    };
    kokoro
        .get_or_init(|| Kokoro::new(kokoro_dir).map_err(|e| format!("{e:#}")))
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
}

fn auto_luxtts(backend: &Backend) -> Result<&LuxTts> {
    let Backend::Auto {
        luxtts,
        luxtts_dir,
        voice_prompt,
        ..
    } = backend
    else {
        unreachable!()
    };
    luxtts
        .get_or_init(|| {
            LuxTts::with_config(
                luxtts_dir,
                LuxTtsConfig {
                    prompt_wav: voice_prompt.clone(),
                    ..LuxTtsConfig::default()
                },
            )
            .map_err(|e| format!("{e:#}"))
        })
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
}

fn auto_supertonic(backend: &Backend) -> Result<&Supertonic> {
    let Backend::Auto {
        supertonic,
        supertonic_dir,
        ..
    } = backend
    else {
        unreachable!()
    };
    supertonic
        .get_or_init(|| Supertonic::new(supertonic_dir).map_err(|e| format!("{e:#}")))
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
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

pub(crate) fn node(model: &rten::Model, name: &str) -> Result<rten::NodeId> {
    use anyhow::Context;
    model
        .node_id(name)
        .with_context(|| format!("the model has no `{name}`"))
}

pub(crate) fn words32(bytes: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    bytes.as_chunks::<4>().0.iter().copied()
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
