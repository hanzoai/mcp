//! TinyVoca lightweight neural ONNX TTS.

use std::{collections::HashMap, fs, path::Path};

use anyhow::{bail, Context, Result};
use rten::{Model, NodeId};
use rten_tensor::{prelude::*, NdTensor, Tensor};

use crate::Language;

use super::{Manner, Speech};

const TINYVOCA_RATE: u32 = 24_000;

pub struct TinyVoca {
    model: Model,
    vocab: HashMap<String, i32>,
}

fn first_node(model: &Model, names: &[&str]) -> Result<NodeId> {
    for &n in names {
        if let Ok(id) = model.node_id(n) {
            return Ok(id);
        }
    }
    bail!("TinyVoca model missing tensor node in {names:?}")
}

impl TinyVoca {
    pub fn new(dir: &Path) -> Result<Self> {
        if !dir.is_dir() {
            bail!("TinyVoca model folder does not exist: {}", dir.display());
        }
        let model_path = ["tinyvoca.int8.onnx", "tinyvoca.onnx", "model.int8.onnx", "model.onnx"]
            .iter()
            .map(|n| dir.join(n))
            .find(|p| p.exists())
            .with_context(|| format!("TinyVoca ONNX file not found in {}", dir.display()))?;
        let tokens_path = dir.join("tokens.txt");
        let vocab = if tokens_path.exists() {
            fs::read_to_string(&tokens_path)?
                .lines()
                .filter_map(|l| l.rsplit_once(' ').or_else(|| l.split_once('\t')))
                .filter_map(|(s, i)| Some((s.to_string(), i.parse().ok()?)))
                .collect()
        } else {
            HashMap::new()
        };
        Ok(TinyVoca {
            model: crate::load(&model_path)?,
            vocab,
        })
    }

    pub fn say(&self, text: &str, _language: Language, manner: Manner) -> Result<Speech> {
        let ids: Vec<i32> = if self.vocab.is_empty() {
            text.chars().map(|c| c as i32).collect()
        } else {
            text.chars()
                .filter_map(|c| self.vocab.get(&c.to_string()).copied())
                .collect()
        };
        if ids.is_empty() {
            bail!("TinyVoca found no pronounceable tokens in text");
        }
        let tokens = NdTensor::from_data([1, ids.len()], ids);
        let mut feeds = vec![(
            first_node(&self.model, &["tokens", "input_ids", "text"])?,
            tokens.into(),
        )];
        if let Ok(speed_id) = first_node(&self.model, &["speed", "length_scale"]) {
            feeds.push((
                speed_id,
                NdTensor::from_data([1], vec![manner.speed]).into(),
            ));
        }
        let [wave] = self
            .model
            .run_n(feeds, [self.model.output_ids()[0]], None)?;
        let wave: Tensor<f32> = wave.try_into()?;
        Ok(Speech {
            sound: wave.to_vec(),
            rate: TINYVOCA_RATE,
        })
    }
}
