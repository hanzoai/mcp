//! ResembleAI/chatterbox-turbo-ONNX pure-Rust `rten` inference.

use std::{collections::HashMap, fs, path::Path};

use anyhow::{bail, Context, Result};
use rten::{Model, NodeId};
use rten_tensor::{prelude::*, NdTensor, Tensor};

use crate::Language;

use super::{Manner, Speech};

const CHATTERBOX_RATE: u32 = 24_000;

pub struct Chatterbox {
    embed: Model,
    lm: Model,
    decoder: Model,
    vocab: HashMap<String, i32>,
}

fn find_model(dir: &Path, base: &str) -> Result<std::path::PathBuf> {
    for suffix in [".int8.onnx", ".onnx"] {
        let p = dir.join(format!("{base}{suffix}"));
        if p.exists() {
            return Ok(p);
        }
    }
    bail!("Chatterbox ONNX graph `{base}.onnx` not found in {}", dir.display())
}

fn first_node(model: &Model, names: &[&str]) -> Result<NodeId> {
    for &n in names {
        if let Ok(id) = model.node_id(n) {
            return Ok(id);
        }
    }
    bail!("Chatterbox model missing node in {names:?}")
}

impl Chatterbox {
    pub fn new(dir: &Path) -> Result<Self> {
        if !dir.is_dir() {
            bail!("Chatterbox model folder does not exist: {}", dir.display());
        }
        let tokens = dir.join("tokens.txt");
        let vocab: HashMap<String, i32> = if tokens.exists() {
            fs::read_to_string(&tokens)
                .context("chatterbox tokens.txt")?
                .lines()
                .filter_map(|l| l.rsplit_once(' ').or_else(|| l.split_once('\t')))
                .filter_map(|(s, i)| Some((s.to_string(), i.parse().ok()?)))
                .collect()
        } else {
            HashMap::new()
        };
        Ok(Chatterbox {
            embed: crate::load(&find_model(dir, "embed_tokens")?)?,
            lm: crate::load(&find_model(dir, "language_model")?)?,
            decoder: crate::load(&find_model(dir, "conditional_decoder")?)?,
            vocab,
        })
    }

    pub fn say(&self, text: &str, _language: Language, manner: Manner) -> Result<Speech> {
        let ids: Vec<i32> = if self.vocab.is_empty() {
            text.bytes().map(|b| i32::from(b) + 1).collect()
        } else {
            text.split_whitespace()
                .filter_map(|w| self.vocab.get(w).copied())
                .collect()
        };
        if ids.is_empty() {
            bail!("Chatterbox found no pronounceable tokens in text");
        }
        let n = ids.len();
        let input_ids = NdTensor::from_data([1, n], ids);
        let [embeds] = self.embed.run_n(
            vec![(first_node(&self.embed, &["input_ids", "tokens"])?, input_ids.into())],
            [self.embed.output_ids()[0]],
            None,
        )?;
        let [speech_tokens] = self.lm.run_n(
            vec![(
                first_node(&self.lm, &["inputs_embeds", "hidden_states"])?,
                rten::ValueOrView::from(&embeds),
            )],
            [self.lm.output_ids()[0]],
            None,
        )?;
        let [wave] = self.decoder.run_n(
            vec![
                (
                    first_node(&self.decoder, &["speech_tokens", "tokens", "cond"])?,
                    rten::ValueOrView::from(&speech_tokens),
                ),
                (
                    first_node(&self.decoder, &["speed", "speaker"])
                        .unwrap_or_else(|_| self.decoder.input_ids()[0]),
                    NdTensor::from_data([1], vec![manner.speed]).into(),
                ),
            ],
            [self.decoder.output_ids()[0]],
            None,
        )?;
        let wave: Tensor<f32> = wave.try_into()?;
        Ok(Speech {
            sound: wave.to_vec(),
            rate: CHATTERBOX_RATE,
        })
    }
}
