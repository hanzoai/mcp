//! Supertonic 3 (OpenRAIL-M) ONNX TTS for Latin & Korean scripts.

use std::{fs, path::Path};

use anyhow::{bail, Context, Result};
use rten::{Model, Value, ValueOrView};
use rten_tensor::{prelude::*, NdTensor, Tensor};
use unicode_normalization::UnicodeNormalization;

use crate::Language;

use super::{node, words32, Manner, Speech, VOICES};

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

    pub fn say(&self, text: &str, language: Language, manner: Manner) -> Result<Speech> {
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
