//! LuxTTS (ZipVoice 4-step distilled, 48 kHz, zero-shot voice cloning, Apache-2.0).
//!
//! Pure-Rust ONNX (`rten`) integration following the ZipVoice 4-step rectified
//! flow-matching architecture (`text_encoder` -> 4-step Euler `flow_decoder` with
//! classifier-free guidance -> `vocoder` at `48_000 Hz`, plus optional zero-shot
//! speaker conditioning from a 3+ second reference WAV prompt).

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};
use rten::{Model, NodeId, Value, ValueOrView};
use rten_tensor::{prelude::*, NdTensor, Tensor};

use crate::{mel::resample, Language};

use super::{kokoro::Kokoro, Manner, Speech};

/// Native LuxTTS / ZipVoice vocoder output sample rate (48 kHz full-band).
pub const LUXTTS_RATE: u32 = 48_000;
/// Distilled 4-step flow-matching ODE step count.
pub const LUXTTS_DEFAULT_STEPS: usize = 4;
/// Minimum reference audio duration (seconds) for zero-shot voice cloning.
pub const LUXTTS_MIN_PROMPT_SECS: f32 = 3.0;
/// Maximum reference audio duration (seconds) kept for conditioning.
pub const LUXTTS_MAX_PROMPT_SECS: f32 = 15.0;
/// Dimension of the speaker-style conditioning vector.
pub const LUXTTS_SPEAKER_DIM: usize = 256;
/// Latent channels per flow-matching frame.
pub const LUXTTS_LATENT_DIM: usize = 100;
/// Samples per vocoder latent frame at 48 kHz (`480` = 10 ms/frame).
pub const LUXTTS_FRAME_SAMPLES: usize = 480;
/// Strict permissive upstream license identifier.
pub const LUXTTS_LICENSE: &str = "Apache-2.0";
/// Canonical upstream model repository.
pub const LUXTTS_UPSTREAM_REPO: &str = "YatharthS/LuxTTS";

/// Downloadable model artifact metadata for strict Apache-2.0 provisioning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LuxTtsAsset {
    pub filename: &'static str,
    pub required: bool,
    pub role: &'static str,
}

/// Model-directory and licensing metadata for [`LuxTts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LuxTtsMetadata {
    pub name: &'static str,
    pub repo: &'static str,
    pub license: &'static str,
    pub folder: &'static str,
    pub sample_rate: u32,
    pub default_steps: usize,
    pub assets: &'static [LuxTtsAsset],
}

pub const LUXTTS_ASSETS: &[LuxTtsAsset] = &[
    LuxTtsAsset {
        filename: "text_encoder.int8.onnx",
        required: true,
        role: "ZipVoice phoneme/token encoder (falls back to text_encoder.onnx)",
    },
    LuxTtsAsset {
        filename: "flow_decoder.int8.onnx",
        required: true,
        role: "4-step distilled flow-matching velocity estimator (or zipvoice.onnx)",
    },
    LuxTtsAsset {
        filename: "vocoder.int8.onnx",
        required: true,
        role: "48 kHz neural vocoder (Vocos-48k, falls back to vocoder.onnx)",
    },
    LuxTtsAsset {
        filename: "prompt_encoder.int8.onnx",
        required: false,
        role: "Optional neural speaker encoder for 3-second zero-shot WAV cloning",
    },
    LuxTtsAsset {
        filename: "tokens.txt",
        required: false,
        role: "Optional token-to-id vocabulary map",
    },
    LuxTtsAsset {
        filename: "luxtts.json",
        required: false,
        role: "Optional flow-matching default overrides (steps, t_shift, guidance_scale)",
    },
];

pub const LUXTTS_METADATA: LuxTtsMetadata = LuxTtsMetadata {
    name: "LuxTTS (ZipVoice 4-step Distilled 48kHz)",
    repo: LUXTTS_UPSTREAM_REPO,
    license: LUXTTS_LICENSE,
    folder: "luxtts",
    sample_rate: LUXTTS_RATE,
    default_steps: LUXTTS_DEFAULT_STEPS,
    assets: LUXTTS_ASSETS,
};

/// Synthesis configuration for [`LuxTts`].
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LuxTtsConfig {
    /// Distilled flow-matching Euler steps (`4` default, valid `1..=16`).
    pub steps: usize,
    /// Output sample rate in Hz (`48_000` native; cleanly sinc-resampled if different).
    pub output_rate: u32,
    /// Classifier-free guidance scale (`3.0` default, valid `0.5..=10.0`).
    pub guidance_scale: f32,
    /// Rectified-flow time-step shift (`0.9` default, valid `0.1..=2.0`).
    pub t_shift: f32,
    /// Optional path to a 3+ second reference WAV file for zero-shot voice cloning.
    pub prompt_wav: Option<PathBuf>,
    /// Optional transcript corresponding to `prompt_wav`.
    pub prompt_text: Option<String>,
    /// Optional voice clone profile name or ID resolved automatically from [`crate::clone_vault::VoiceCloneVault`].
    #[serde(default)]
    pub clone_profile: Option<String>,
    /// Optional custom vault root directory (defaults to `~/.hanzo/voices/clones`).
    #[serde(default)]
    pub clone_vault_dir: Option<PathBuf>,
    /// Output/prompt RMS normalization target (`0.08` default, valid `0.005..=0.5`).
    pub target_rms: f32,
}

impl Default for LuxTtsConfig {
    fn default() -> Self {
        LuxTtsConfig {
            steps: LUXTTS_DEFAULT_STEPS,
            output_rate: LUXTTS_RATE,
            guidance_scale: 3.0,
            t_shift: 0.9,
            prompt_wav: None,
            prompt_text: None,
            clone_profile: None,
            clone_vault_dir: None,
            target_rms: 0.08,
        }
    }
}

impl LuxTtsConfig {
    pub fn validate(&self) -> Result<()> {
        if !(1..=16).contains(&self.steps) {
            bail!("LuxTTS steps must be in 1..=16, got {}", self.steps);
        }
        if !(8_000..=96_000).contains(&self.output_rate) {
            bail!(
                "LuxTTS output_rate must be in 8000..=96000 Hz, got {}",
                self.output_rate
            );
        }
        if !self.guidance_scale.is_finite() || !(0.5..=10.0).contains(&self.guidance_scale) {
            bail!(
                "LuxTTS guidance_scale must be in 0.5..=10.0, got {}",
                self.guidance_scale
            );
        }
        if !self.t_shift.is_finite() || !(0.1..=2.0).contains(&self.t_shift) {
            bail!("LuxTTS t_shift must be in 0.1..=2.0, got {}", self.t_shift);
        }
        if !self.target_rms.is_finite() || !(0.005..=0.5).contains(&self.target_rms) {
            bail!(
                "LuxTTS target_rms must be in 0.005..=0.5, got {}",
                self.target_rms
            );
        }
        Ok(())
    }

    /// Computes the shifted rectified-flow time grid `t[0..=steps]` from `0.0` to `1.0`.
    pub fn flow_schedule(&self) -> Result<Vec<f32>> {
        self.validate()?;
        let n = self.steps;
        let shift = self.t_shift;
        let mut grid = Vec::with_capacity(n + 1);
        for i in 0..=n {
            let u = i as f32 / n as f32;
            // ZipVoice / Flux shifted schedule: concentrates steps where flow curvature is highest.
            let t = if i == 0 {
                0.0
            } else if i == n {
                1.0
            } else {
                (shift * u) / (1.0 + (shift - 1.0) * u)
            };
            grid.push(t);
        }
        Ok(grid)
    }
}

/// Prepared 3+ second reference voice-cloning prompt normalized to 48 kHz mono.
#[derive(Clone, Debug)]
pub struct VoicePrompt {
    pub samples_48k: Vec<f32>,
    pub duration_secs: f32,
    /// Unit-normalized 256-dim acoustic conditioning embedding.
    pub embedding: Vec<f32>,
    pub transcript: Option<String>,
}

impl VoicePrompt {
    /// Loads and validates a 3+ second zero-shot voice-cloning WAV prompt from disk.
    pub fn from_wav(path: &Path, transcript: Option<String>) -> Result<Self> {
        Self::from_wav_with_min_secs(path, transcript, LUXTTS_MIN_PROMPT_SECS)
    }

    /// Resolves a consent-verified studio-cleaned `48 kHz` reference WAV directly from
    /// a [`crate::clone_vault::VoiceCloneVault`] by profile name or content-addressed ID.
    pub fn from_vault(
        vault: &crate::clone_vault::VoiceCloneVault,
        name_or_id: &str,
        transcript_override: Option<String>,
    ) -> Result<Self> {
        let wav_path = vault.resolve_reference_wav(name_or_id, LUXTTS_RATE)?;
        let transcript = match transcript_override {
            Some(t) => Some(t),
            None => vault.get_profile(name_or_id)?.and_then(|p| p.transcript),
        };
        Self::from_wav_with_min_secs(
            &wav_path,
            transcript,
            crate::clone_vault::MIN_ACTIVE_SPEECH_SECS,
        )
    }

    fn from_wav_with_min_secs(
        path: &Path,
        transcript: Option<String>,
        min_secs: f32,
    ) -> Result<Self> {
        let bytes = fs::read(path)
            .with_context(|| format!("cannot read LuxTTS voice prompt {}", path.display()))?;
        let (pcm, rate) = decode_wav_mono(&bytes)
            .with_context(|| format!("invalid WAV prompt {}", path.display()))?;
        Self::from_pcm_with_min_secs(&pcm, rate, transcript, min_secs)
    }

    /// Prepares a 3+ second zero-shot voice-cloning prompt from mono PCM at `rate` Hz.
    pub fn from_pcm(samples: &[f32], rate: u32, transcript: Option<String>) -> Result<Self> {
        Self::from_pcm_with_min_secs(samples, rate, transcript, LUXTTS_MIN_PROMPT_SECS)
    }

    fn from_pcm_with_min_secs(
        samples: &[f32],
        rate: u32,
        transcript: Option<String>,
        min_secs: f32,
    ) -> Result<Self> {
        if !(8_000..=96_000).contains(&rate) {
            bail!("unsupported voice prompt sample rate: {rate} Hz");
        }
        if samples.is_empty() {
            bail!("voice cloning prompt is empty");
        }
        let duration_secs = samples.len() as f32 / rate as f32;
        if duration_secs + 1e-3 < min_secs {
            bail!(
                "LuxTTS zero-shot voice cloning requires at least {:.1} s of reference audio (got {:.2} s)",
                min_secs,
                duration_secs
            );
        }
        let max_in = (LUXTTS_MAX_PROMPT_SECS * rate as f32) as usize;
        let clipped = &samples[..samples.len().min(max_in)];
        let mut samples_48k = if rate == LUXTTS_RATE {
            clipped.to_vec()
        } else {
            resample(clipped, rate, LUXTTS_RATE)
        };
        let rms = rms_level(&samples_48k);
        if rms < 1e-5 {
            bail!("LuxTTS voice cloning prompt is silent (RMS {rms:.2e})");
        }
        normalize_rms(&mut samples_48k, 0.08);
        let embedding = extract_speaker_embedding(&samples_48k);
        let duration_secs = samples_48k.len() as f32 / LUXTTS_RATE as f32;
        Ok(VoicePrompt {
            samples_48k,
            duration_secs,
            embedding,
            transcript,
        })
    }
}

enum Engine {
    /// Multi-graph ZipVoice ONNX (`text_encoder` + 4-step `flow_decoder` + 48 kHz `vocoder`).
    ZipVoice {
        text_encoder: Model,
        flow_decoder: Model,
        vocoder: Model,
        prompt_encoder: Option<Model>,
    },
    /// Fused end-to-end single-graph LuxTTS ONNX.
    Fused(Model),
    /// Strict Apache-2.0 Kokoro fallback resampled cleanly to `config.output_rate` (48 kHz).
    KokoroFallback(Box<Kokoro>),
}

/// Apache-2.0 LuxTTS 4-step distilled 48 kHz voice-cloning TTS engine.
pub struct LuxTts {
    engine: Engine,
    config: LuxTtsConfig,
    vocab: HashMap<String, i32>,
    prompt: Option<VoicePrompt>,
}

impl LuxTts {
    /// Opens LuxTTS ONNX weights from `dir` using default 4-step 48 kHz config.
    pub fn new(dir: &Path) -> Result<Self> {
        Self::with_config(dir, LuxTtsConfig::default())
    }

    /// Opens LuxTTS ONNX weights from `dir` with explicit [`LuxTtsConfig`].
    pub fn with_config(dir: &Path, mut config: LuxTtsConfig) -> Result<Self> {
        if !dir.is_dir() {
            bail!("LuxTTS model folder does not exist: {}", dir.display());
        }
        // Apply optional model-dir `luxtts.json` defaults before validating.
        let json_path = dir.join("luxtts.json");
        if json_path.exists() {
            if let Ok(raw) = fs::read_to_string(&json_path) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if let Some(s) = val.get("steps").and_then(|v| v.as_u64()) {
                        config.steps = s as usize;
                    }
                    if let Some(g) = val.get("guidance_scale").and_then(|v| v.as_f64()) {
                        config.guidance_scale = g as f32;
                    }
                    if let Some(ts) = val.get("t_shift").and_then(|v| v.as_f64()) {
                        config.t_shift = ts as f32;
                    }
                }
            }
        }
        config.validate()?;

        let vocab = load_vocab(&dir.join("tokens.txt"))?;
        let engine = if let Some(fused) = find_any_model(dir, &["luxtts", "model"]) {
            Engine::Fused(crate::load(&fused)?)
        } else {
            let text_path = find_any_model(dir, &["text_encoder"])
                .with_context(|| format!("LuxTTS text_encoder ONNX not found in {}", dir.display()))?;
            let flow_path =
                find_any_model(dir, &["flow_decoder", "zipvoice", "vector_estimator"]).with_context(
                    || format!("LuxTTS flow_decoder ONNX not found in {}", dir.display()),
                )?;
            let vocoder_path = find_any_model(dir, &["vocoder", "vocos"])
                .with_context(|| format!("LuxTTS vocoder ONNX not found in {}", dir.display()))?;
            let prompt_encoder = find_any_model(dir, &["prompt_encoder", "speaker_encoder"])
                .map(|p| crate::load(&p))
                .transpose()?;
            Engine::ZipVoice {
                text_encoder: crate::load(&text_path)?,
                flow_decoder: crate::load(&flow_path)?,
                vocoder: crate::load(&vocoder_path)?,
                prompt_encoder,
            }
        };

        let prompt = Self::resolve_prompt_from_config(&config)?;

        Ok(LuxTts {
            engine,
            config,
            vocab,
            prompt,
        })
    }

    /// Opens native LuxTTS ONNX if present in `luxtts_dir`, otherwise falls back cleanly
    /// to Apache-2.0 [`Kokoro`] resampled to `config.output_rate` (default 48 kHz).
    pub fn open_or_kokoro_fallback(
        luxtts_dir: &Path,
        kokoro_dir: &Path,
        config: LuxTtsConfig,
    ) -> Result<Self> {
        config.validate()?;
        if luxtts_dir.is_dir() {
            if let Ok(native) = Self::with_config(luxtts_dir, config.clone()) {
                return Ok(native);
            }
        }
        let kokoro = Kokoro::new(kokoro_dir)?;
        let prompt = Self::resolve_prompt_from_config(&config)?;
        Ok(LuxTts {
            engine: Engine::KokoroFallback(Box::new(kokoro)),
            config,
            vocab: HashMap::new(),
            prompt,
        })
    }

    /// Resolves a [`VoicePrompt`] from `config.clone_profile` (via [`crate::clone_vault::VoiceCloneVault`])
    /// or falls back to `config.prompt_wav`.
    pub fn resolve_prompt_from_config(config: &LuxTtsConfig) -> Result<Option<VoicePrompt>> {
        if let Some(name_or_id) = config.clone_profile.as_deref() {
            let vault = match config.clone_vault_dir.as_deref() {
                Some(dir) => crate::clone_vault::VoiceCloneVault::open(dir)?,
                None => crate::clone_vault::VoiceCloneVault::open_default()?,
            };
            return Ok(Some(VoicePrompt::from_vault(
                &vault,
                name_or_id,
                config.prompt_text.clone(),
            )?));
        }
        config
            .prompt_wav
            .as_deref()
            .map(|p| VoicePrompt::from_wav(p, config.prompt_text.clone()))
            .transpose()
    }

    pub fn config(&self) -> &LuxTtsConfig {
        &self.config
    }

    pub fn prompt(&self) -> Option<&VoicePrompt> {
        self.prompt.as_ref()
    }

    pub fn is_fallback(&self) -> bool {
        matches!(self.engine, Engine::KokoroFallback(_))
    }

    /// Installs or replaces the active zero-shot 3-second voice-cloning prompt.
    pub fn set_voice_prompt(&mut self, prompt: VoicePrompt) {
        self.prompt = Some(prompt);
    }

    /// Loads and installs a voice clone profile directly from `vault` by name or ID,
    /// automatically resolving its studio-cleaned `48 kHz` reference WAV.
    pub fn set_voice_clone_profile(
        &mut self,
        vault: &crate::clone_vault::VoiceCloneVault,
        name_or_id: &str,
    ) -> Result<&VoicePrompt> {
        let prompt = VoicePrompt::from_vault(vault, name_or_id, self.config.prompt_text.clone())?;
        self.config.clone_profile = Some(name_or_id.to_string());
        self.prompt = Some(prompt);
        Ok(self.prompt.as_ref().unwrap())
    }

    /// Synthesizes with the 4-step flow driver using a vault profile name or ID directly.
    pub fn synthesize_with_vault_profile<F, V>(
        config: &LuxTtsConfig,
        vault: &crate::clone_vault::VoiceCloneVault,
        name_or_id: &str,
        text: &str,
        manner: Manner,
        velocity_field: F,
        vocoder: V,
    ) -> Result<Speech>
    where
        F: FnMut(&[f32], f32, f32, &[f32], usize) -> Vec<f32>,
        V: FnMut(&[f32], usize) -> Vec<f32>,
    {
        let prompt = VoicePrompt::from_vault(vault, name_or_id, config.prompt_text.clone())?;
        Self::synthesize_with_flow_fn(config, text, manner, Some(&prompt), velocity_field, vocoder)
    }

    /// Clears the active voice-cloning prompt (reverts to built-in speaker voices).
    pub fn clear_voice_prompt(&mut self) {
        self.prompt = None;
    }

    /// Synthesizes `text` at `config.output_rate` (default `48_000 Hz`).
    pub fn say(&self, text: &str, language: Language, manner: Manner) -> Result<Speech> {
        self.say_at_rate(text, language, manner, self.config.output_rate)
    }

    /// Synthesizes `text` and cleanly resamples from 48 kHz to `target_rate` if needed.
    pub fn say_at_rate(
        &self,
        text: &str,
        language: Language,
        manner: Manner,
        target_rate: u32,
    ) -> Result<Speech> {
        if text.trim().is_empty() {
            bail!("LuxTTS cannot synthesize empty text");
        }
        let speech = match &self.engine {
            Engine::ZipVoice {
                text_encoder,
                flow_decoder,
                vocoder,
                prompt_encoder,
            } => self.run_zipvoice(
                text_encoder,
                flow_decoder,
                vocoder,
                prompt_encoder.as_ref(),
                text,
                manner,
            )?,
            Engine::Fused(model) => self.run_fused(model, text, manner)?,
            Engine::KokoroFallback(kokoro) => {
                let mut base = kokoro.say(text, language, manner)?;
                if base.rate != LUXTTS_RATE {
                    base.sound = resample(&base.sound, base.rate, LUXTTS_RATE);
                    base.rate = LUXTTS_RATE;
                }
                base
            }
        };
        Ok(resample_speech(speech, target_rate))
    }

    /// Pure-Rust 4-step Euler rectified-flow synthesis driver accepting injectable
    /// velocity and vocoder closures (used by ONNX runners and deterministic tests).
    pub fn synthesize_with_flow_fn<F, V>(
        config: &LuxTtsConfig,
        text: &str,
        manner: Manner,
        prompt: Option<&VoicePrompt>,
        mut velocity_field: F,
        mut vocoder: V,
    ) -> Result<Speech>
    where
        F: FnMut(&[f32], f32, f32, &[f32], usize) -> Vec<f32>,
        V: FnMut(&[f32], usize) -> Vec<f32>,
    {
        config.validate()?;
        if text.trim().is_empty() {
            bail!("LuxTTS cannot synthesize empty text");
        }
        let schedule = config.flow_schedule()?;
        let speaker = speaker_conditioning(prompt, manner.voice);
        let frames = estimate_frames(text, manner.speed);
        let total = LUXTTS_LATENT_DIM * frames;
        let mut latent = deterministic_noise(total, text, manner.voice);

        // 4-step Euler integration along the shifted rectified-flow path t: 0 -> 1.
        for step in 0..config.steps {
            let t0 = schedule[step];
            let dt = schedule[step + 1] - t0;
            let vel = velocity_field(&latent, t0, config.guidance_scale, &speaker, frames);
            if vel.len() != latent.len() {
                bail!(
                    "LuxTTS flow velocity length mismatch: expected {}, got {}",
                    latent.len(),
                    vel.len()
                );
            }
            for (x, v) in latent.iter_mut().zip(&vel) {
                *x += dt * *v;
            }
        }

        let mut sound = vocoder(&latent, frames);
        if rms_level(&sound) > 1e-6 {
            normalize_rms(&mut sound, config.target_rms);
        }
        Ok(resample_speech(
            Speech {
                sound,
                rate: LUXTTS_RATE,
            },
            config.output_rate,
        ))
    }

    fn tokenize(&self, text: &str) -> Vec<i32> {
        if self.vocab.is_empty() {
            text.chars().map(|c| c as i32).collect()
        } else {
            text.chars()
                .filter_map(|c| self.vocab.get(&c.to_string()).copied())
                .collect()
        }
    }

    fn speaker_vector(&self, prompt_encoder: Option<&Model>, voice: usize) -> Result<Vec<f32>> {
        if let (Some(enc), Some(prompt)) = (prompt_encoder, &self.prompt) {
            let wav = NdTensor::from_data([1, prompt.samples_48k.len()], prompt.samples_48k.clone());
            let [emb] = enc.run_n(
                vec![(first_node(enc, &["audio", "prompt_wav", "wav", "input"])?, wav.into())],
                [enc.output_ids()[0]],
                crate::one(),
            )?;
            let emb: Tensor<f32> = emb.try_into()?;
            let mut vec = emb.to_vec();
            vec.resize(LUXTTS_SPEAKER_DIM, 0.0);
            return Ok(vec);
        }
        Ok(speaker_conditioning(self.prompt.as_ref(), voice))
    }

    fn run_zipvoice(
        &self,
        text_encoder: &Model,
        flow_decoder: &Model,
        vocoder: &Model,
        prompt_encoder: Option<&Model>,
        text: &str,
        manner: Manner,
    ) -> Result<Speech> {
        let ids = self.tokenize(text);
        if ids.is_empty() {
            bail!("LuxTTS found no pronounceable tokens");
        }
        let t_len = ids.len();
        let text_ids = NdTensor::from_data([1, t_len], ids);
        let text_mask = NdTensor::from_data([1, 1, t_len], vec![1.0f32; t_len]);
        let speaker = self.speaker_vector(prompt_encoder, manner.voice)?;
        let spk_tensor = NdTensor::from_data([1, LUXTTS_SPEAKER_DIM], speaker);

        let mut enc_feeds = vec![(
            first_node(text_encoder, &["text_ids", "tokens", "input_ids"])?,
            text_ids.view().into(),
        )];
        if let Ok(mask_id) = first_node(text_encoder, &["text_mask", "attention_mask"]) {
            enc_feeds.push((mask_id, text_mask.view().into()));
        }
        if let Ok(spk_id) = first_node(text_encoder, &["speaker", "style", "prompt_emb"]) {
            enc_feeds.push((spk_id, spk_tensor.view().into()));
        }
        let [text_cond] =
            text_encoder.run_n(enc_feeds, [text_encoder.output_ids()[0]], None)?;

        let frames = estimate_frames(text, manner.speed);
        let schedule = self.config.flow_schedule()?;
        let mut latent: Value = NdTensor::from_data(
            [1, LUXTTS_LATENT_DIM, frames],
            deterministic_noise(LUXTTS_LATENT_DIM * frames, text, manner.voice),
        )
        .into();
        let latent_mask = NdTensor::from_data([1, 1, frames], vec![1.0f32; frames]);

        for step in 0..self.config.steps {
            let t0 = schedule[step];
            let dt = schedule[step + 1] - t0;
            let mut feeds = vec![
                (
                    first_node(flow_decoder, &["x", "noisy_latent", "latent"])?,
                    ValueOrView::from(&latent),
                ),
                (
                    first_node(flow_decoder, &["text_cond", "text_emb", "cond"])?,
                    ValueOrView::from(&text_cond),
                ),
            ];
            if let Ok(t_id) = first_node(flow_decoder, &["t", "time", "current_step"]) {
                feeds.push((t_id, NdTensor::from_data([1], vec![t0]).into()));
            }
            if let Ok(dt_id) = first_node(flow_decoder, &["dt", "step_size"]) {
                feeds.push((dt_id, NdTensor::from_data([1], vec![dt]).into()));
            }
            if let Ok(cfg_id) = first_node(flow_decoder, &["guidance_scale", "cfg"]) {
                feeds.push((
                    cfg_id,
                    NdTensor::from_data([1], vec![self.config.guidance_scale]).into(),
                ));
            }
            if let Ok(spk_id) = first_node(flow_decoder, &["speaker", "style", "prompt_emb"]) {
                feeds.push((spk_id, spk_tensor.view().into()));
            }
            if let Ok(m_id) = first_node(flow_decoder, &["latent_mask", "mask"]) {
                feeds.push((m_id, latent_mask.view().into()));
            }
            let [next_val] = flow_decoder.run_n(feeds, [flow_decoder.output_ids()[0]], None)?;
            latent = next_val;
        }

        let [wave] = vocoder.run_n(
            vec![(
                first_node(vocoder, &["latent", "mel", "features", "x"])?,
                ValueOrView::from(&latent),
            )],
            [vocoder.output_ids()[0]],
            None,
        )?;
        let wave: Tensor<f32> = wave.try_into()?;
        let mut sound = wave.to_vec();
        if rms_level(&sound) > 1e-6 {
            normalize_rms(&mut sound, self.config.target_rms);
        }
        Ok(Speech {
            sound,
            rate: LUXTTS_RATE,
        })
    }

    fn run_fused(&self, model: &Model, text: &str, manner: Manner) -> Result<Speech> {
        let ids = self.tokenize(text);
        if ids.is_empty() {
            bail!("LuxTTS found no pronounceable tokens");
        }
        let tokens = NdTensor::from_data([1, ids.len()], ids);
        let speaker = speaker_conditioning(self.prompt.as_ref(), manner.voice);
        let mut feeds = vec![(
            first_node(model, &["tokens", "text_ids", "input_ids"])?,
            tokens.into(),
        )];
        if let Ok(spk_id) = first_node(model, &["speaker", "style", "prompt_emb"]) {
            feeds.push((spk_id, NdTensor::from_data([1, LUXTTS_SPEAKER_DIM], speaker).into()));
        }
        if let Ok(sp_id) = first_node(model, &["speed", "length_scale"]) {
            feeds.push((sp_id, NdTensor::from_data([1], vec![manner.speed]).into()));
        }
        if let Ok(st_id) = first_node(model, &["steps", "num_steps"]) {
            feeds.push((st_id, NdTensor::from_data([1], vec![self.config.steps as i32]).into()));
        }
        let [wave] = model.run_n(feeds, [model.output_ids()[0]], None)?;
        let wave: Tensor<f32> = wave.try_into()?;
        Ok(Speech {
            sound: wave.to_vec(),
            rate: LUXTTS_RATE,
        })
    }
}

/// Resamples a [`Speech`] buffer cleanly to `target_rate` when rates differ.
pub fn resample_speech(speech: Speech, target_rate: u32) -> Speech {
    if speech.rate == target_rate {
        return speech;
    }
    Speech {
        sound: resample(&speech.sound, speech.rate, target_rate),
        rate: target_rate,
    }
}

fn find_any_model(dir: &Path, bases: &[&str]) -> Option<PathBuf> {
    for base in bases {
        for suffix in [".int8.onnx", ".onnx"] {
            let p = dir.join(format!("{base}{suffix}"));
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn load_vocab(path: &Path) -> Result<HashMap<String, i32>> {
    if !path.exists() {
        return Ok(HashMap::new());
    }
    let raw = fs::read_to_string(path).with_context(|| format!("{}", path.display()))?;
    Ok(raw
        .lines()
        .filter_map(|l| l.rsplit_once(' ').or_else(|| l.split_once('\t')))
        .filter_map(|(s, i)| Some((s.to_string(), i.parse().ok()?)))
        .collect())
}

fn first_node(model: &Model, names: &[&str]) -> Result<NodeId> {
    for &n in names {
        if let Ok(id) = model.node_id(n) {
            return Ok(id);
        }
    }
    bail!("LuxTTS ONNX graph missing node in {names:?}")
}

fn estimate_frames(text: &str, speed: f32) -> usize {
    let chars = text.chars().filter(|c| !c.is_whitespace()).count().max(1);
    let secs = (chars as f32 * 0.068 / speed.clamp(0.7, 2.0)).clamp(0.25, 30.0);
    ((secs * LUXTTS_RATE as f32) as usize)
        .div_ceil(LUXTTS_FRAME_SAMPLES)
        .max(25)
}

fn deterministic_noise(count: usize, text: &str, voice: usize) -> Vec<f32> {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64 ^ ((voice as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9));
    for b in text.bytes() {
        seed = seed.rotate_left(7) ^ u64::from(b);
    }
    if seed == 0 {
        seed = 1;
    }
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

fn speaker_conditioning(prompt: Option<&VoicePrompt>, voice: usize) -> Vec<f32> {
    if let Some(p) = prompt {
        return p.embedding.clone();
    }
    // Deterministic orthonormal-style built-in speaker preset vector.
    let mut vec = vec![0.0f32; LUXTTS_SPEAKER_DIM];
    for (i, slot) in vec.iter_mut().enumerate() {
        let phase = (i as f32 + 1.0) * (voice as f32 + 1.37) * 0.618_034;
        *slot = phase.sin();
    }
    l2_normalize(&mut vec);
    vec
}

/// Extracts a deterministic 256-dim zero-mean L2-normalized log-spectral timbre
/// embedding across the 48 kHz voice-cloning reference prompt.
fn extract_speaker_embedding(samples_48k: &[f32]) -> Vec<f32> {
    use rustfft::{num_complex::Complex32, FftPlanner};

    const FFT_N: usize = 512;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT_N);
    let mut window = [0.0f32; FFT_N];
    for (n, w) in window.iter_mut().enumerate() {
        *w = 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / FFT_N as f32).cos();
    }

    let mut psd_acc = [0.0f64; LUXTTS_SPEAKER_DIM];
    let mut buf = [Complex32::default(); FFT_N];
    let stride = (samples_48k.len().saturating_sub(FFT_N) / 64).max(FFT_N / 2);
    let mut frames = 0usize;
    let mut pos = 0usize;
    while pos + FFT_N <= samples_48k.len() {
        for i in 0..FFT_N {
            buf[i] = Complex32::new(samples_48k[pos + i] * window[i], 0.0);
        }
        fft.process(&mut buf);
        for k in 0..LUXTTS_SPEAKER_DIM {
            psd_acc[k] += f64::from(buf[k + 1].norm_sqr());
        }
        frames += 1;
        pos += stride;
    }

    let inv = 1.0 / frames.max(1) as f64;
    let mut emb: Vec<f32> = psd_acc
        .iter()
        .map(|&p| ((p * inv) + 1e-10).ln() as f32)
        .collect();
    // Cepstral-style mean subtraction removes overall loudness so cosine similarity
    // captures vocal-tract formant timbre rather than gain.
    let mean = emb.iter().sum::<f32>() / emb.len() as f32;
    for v in &mut emb {
        *v -= mean;
    }
    l2_normalize(&mut emb);
    emb
}

fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-9 {
        let inv = 1.0 / norm;
        for x in v.iter_mut() {
            *x *= inv;
        }
    }
}

fn rms_level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt()
}

fn normalize_rms(samples: &mut [f32], target_rms: f32) {
    let rms = rms_level(samples);
    if rms <= 1e-7 {
        return;
    }
    let scale = (target_rms / rms).min(8.0);
    for s in samples.iter_mut() {
        *s = (*s * scale).clamp(-0.98, 0.98);
    }
}

/// Pure-Rust RIFF/WAVE decoder supporting PCM16, PCM24, and IEEE float32 (mono or multi-channel).
pub fn decode_wav_mono(bytes: &[u8]) -> Result<(Vec<f32>, u32)> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("not a valid RIFF/WAVE file");
    }
    let mut pos = 12usize;
    let mut rate = LUXTTS_RATE;
    let mut channels = 1u16;
    let mut bits = 16u16;
    let mut format = 1u16;
    let mut data: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let start = pos + 8;
        let end = start.saturating_add(size).min(bytes.len());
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

    let data = data.context("WAV file has no `data` chunk")?;
    let ch = usize::from(channels.max(1));
    let inv_ch = 1.0 / ch as f32;
    let samples = match (format, bits) {
        (3, 32) => data
            .chunks_exact(4 * ch)
            .map(|frame| {
                let sum: f32 = frame
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
                    .sum();
                sum * inv_ch
            })
            .collect(),
        (1, 16) => data
            .chunks_exact(2 * ch)
            .map(|frame| {
                let sum: f32 = frame
                    .chunks_exact(2)
                    .map(|c| f32::from(i16::from_le_bytes(c.try_into().unwrap())) / 32768.0)
                    .sum();
                sum * inv_ch
            })
            .collect(),
        (1, 24) => data
            .chunks_exact(3 * ch)
            .map(|frame| {
                let sum: f32 = frame
                    .chunks_exact(3)
                    .map(|c| {
                        let raw = ((i32::from(c[2] as i8)) << 16)
                            | (i32::from(c[1]) << 8)
                            | i32::from(c[0]);
                        raw as f32 / 8_388_608.0
                    })
                    .sum();
                sum * inv_ch
            })
            .collect(),
        _ => bail!("unsupported WAV encoding format={format} bits={bits}"),
    };
    Ok((samples, rate))
}
