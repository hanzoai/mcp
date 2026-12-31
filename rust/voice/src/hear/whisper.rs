//! Whisper large-v3-turbo (MIT) ONNX encoder-decoder ASR.

use std::{fs, path::Path};

use anyhow::{Context, Result};
use rten::{Model, ValueOrView};
use rten_tensor::{prelude::*, NdTensor, Tensor};

use crate::{
    mel::{Kind, Mel},
    Language,
};

use super::{base64_decode, largest, node, Threads, EDGE_PAD_SAMPLES};

const EOT: usize = 50257;
const SOT: usize = 50258;
const TRANSCRIBE: usize = 50360;
const PREV: usize = 50362;
const NO_TIMESTAMPS: usize = 50364;
/// Quiet added after the words, 10 s.
const PAD: usize = 10 * 16_000;
const MANDARIN: usize = 50260;
/// Tokens that are sounds, brackets and marks rather than words.
const NOISE: &[usize] = &[
    1, 2, 7, 8, 9, 10, 14, 25, 26, 27, 28, 29, 31, 58, 59, 60, 61, 62, 63, 90, 91, 92, 93, 359,
    503, 522, 542, 873, 893, 902, 918, 922, 931, 1350, 1853, 1982, 2460, 2627, 3246, 3253, 3268,
    3536, 3846, 3961, 4183, 4667, 6585, 6647, 7273, 9061, 9383, 10428, 10929, 11938, 12033, 12331,
    12562, 13793, 14157, 14635, 15265, 15618, 16553, 16604, 18362, 18956, 20075, 21675, 22520,
    26130, 26161, 26435, 28279, 29464, 31650, 32302, 32470, 36865, 42863, 47425, 49870, 50254,
];

pub struct Whisper {
    encoder: Model,
    decoder: Model,
    pieces: Vec<Vec<u8>>,
    language: usize,
    mel: Mel,
}

impl Whisper {
    pub fn new(dir: &Path, language: Language) -> Result<Self> {
        let list = fs::read_to_string(dir.join("tokens.txt")).context("cannot read tokens.txt")?;
        let pieces = list
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(piece, _)| base64_decode(piece))
            .collect();
        Ok(Whisper {
            encoder: crate::load(&dir.join("encoder.int8.onnx"))?,
            decoder: crate::load(&dir.join("decoder.int8.onnx"))?,
            pieces,
            language: match language {
                Language::En => 50259,
                Language::Zh => 50260,
                Language::Es => 50262,
                Language::Ko => 50264,
                Language::Fr => 50265,
                Language::Pl => 50269,
            },
            mel: Mel::new(Kind::Whisper, 128),
        })
    }

    /// Longest-match tokens for `text`, enough to bias toward its words.
    fn tokens(&self, text: &str) -> Vec<usize> {
        let mut at = 0;
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        while at < bytes.len() {
            let found = (0..EOT.min(self.pieces.len()))
                .filter(|&i| !self.pieces[i].is_empty() && bytes[at..].starts_with(&self.pieces[i]))
                .max_by_key(|&i| self.pieces[i].len());
            match found {
                Some(i) => {
                    at += self.pieces[i].len();
                    out.push(i);
                }
                None => at += 1,
            }
        }
        out
    }

    pub(crate) fn hear(&self, sound: &[f32], names: &[String], threads: Threads) -> Result<String> {
        if sound.len() < 1600 {
            return Ok(String::new());
        }
        // Lead with 250 ms quiet + up to 10 s trailing quiet within the 30 s window.
        let mut clipped = Vec::with_capacity(EDGE_PAD_SAMPLES + sound.len().min(29 * 16_000));
        clipped.resize(EDGE_PAD_SAMPLES, 0.0);
        clipped.extend_from_slice(&sound[..sound.len().min(29 * 16_000 - EDGE_PAD_SAMPLES)]);
        let padded = (clipped.len() + PAD).min(30 * 16_000);
        clipped.resize(padded, 0.0);
        let (frames, values) = self.mel.features(&clipped);
        let e = &self.encoder;
        let [cross_k, cross_v] = e.run_n(
            vec![(
                node(e, "mel")?,
                NdTensor::from_data([1, 128, frames], values).into(),
            )],
            [node(e, "n_layer_cross_k")?, node(e, "n_layer_cross_v")?],
            threads(),
        )?;
        let cross_k: Tensor<f32> = cross_k.try_into()?;
        let cross_v: Tensor<f32> = cross_v.try_into()?;

        let mut prompt = Vec::new();
        // Words said to have come before. For Mandarin they are in the
        // simplified script, which the answer then keeps to.
        let mut before = if self.language == MANDARIN {
            "以下是普通话的句子。".to_string()
        } else {
            String::new()
        };
        if !names.is_empty() {
            before = format!("{before} {}", names.join(", "));
        }
        if !before.is_empty() {
            let mut bias = self.tokens(&before);
            bias.truncate(120);
            prompt.push(PREV);
            prompt.extend(bias);
        }
        prompt.extend([SOT, self.language, TRANSCRIBE, NO_TIMESTAMPS]);

        let d = &self.decoder;
        let ids = [
            node(d, "tokens")?,
            node(d, "in_n_layer_self_k_cache")?,
            node(d, "in_n_layer_self_v_cache")?,
            node(d, "n_layer_cross_k")?,
            node(d, "n_layer_cross_v")?,
            node(d, "offset")?,
        ];
        let outputs = [
            node(d, "logits")?,
            node(d, "out_n_layer_self_k_cache")?,
            node(d, "out_n_layer_self_v_cache")?,
        ];
        let layers = cross_k.shape()[0];
        let state = cross_k.shape()[cross_k.ndim() - 1];
        let mut self_k: Tensor<f32> = Tensor::zeros(&[layers, 1, 448, state]);
        let mut self_v = self_k.clone();
        let mut next = prompt;
        let mut offset = 0;
        let mut said: Vec<usize> = Vec::new();
        // Nobody says more than a dozen tokens a second.
        let most = 8 + (padded - PAD.min(padded)) / 16_000 * 12;
        while said.len() < most.min(200) && offset + next.len() < 448 {
            let tokens: Vec<i32> = next.iter().map(|&t| t as i32).collect();
            let [logits, k, v] = d.run_n(
                vec![
                    (
                        ids[0],
                        NdTensor::from_data([1, tokens.len()], tokens).into(),
                    ),
                    (ids[1], ValueOrView::from(self_k.view())),
                    (ids[2], ValueOrView::from(self_v.view())),
                    (ids[3], ValueOrView::from(cross_k.view())),
                    (ids[4], ValueOrView::from(cross_v.view())),
                    (ids[5], NdTensor::from_data([1], vec![offset as i32]).into()),
                ],
                outputs,
                threads(),
            )?;
            offset += next.len();
            self_k = k.try_into()?;
            self_v = v.try_into()?;
            let logits: NdTensor<f32, 3> = logits.try_into()?;
            let last = logits.size(1) - 1;
            let mut row = logits.slice((0, last)).to_vec();
            for (t, value) in row.iter_mut().enumerate() {
                if t > EOT || NOISE.contains(&t) {
                    *value = f32::MIN;
                }
            }
            let token = largest(&row);
            if token == EOT || looping(&said) {
                break;
            }
            said.push(token);
            next = vec![token];
        }
        let bytes: Vec<u8> = said
            .iter()
            .filter_map(|&t| self.pieces.get(t))
            .flatten()
            .copied()
            .collect();
        Ok(String::from_utf8_lossy(&bytes).trim().to_string())
    }
}

/// The last few tokens said three times over: the decoder is stuck.
fn looping(said: &[usize]) -> bool {
    (1..=24).any(|n| {
        said.len() >= 3 * n && {
            let tail = &said[said.len() - 3 * n..];
            tail[..n] == tail[n..2 * n] && tail[..n] == tail[2 * n..]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_loops() {
        assert_eq!(base64_decode("IHRoYXQ="), b" that");
        assert!(looping(&[5, 6, 5, 6, 5, 6]));
        assert!(!looping(&[5, 6, 7, 5, 6]));
    }
}
