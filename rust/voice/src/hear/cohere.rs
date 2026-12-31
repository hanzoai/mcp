//! CohereLabs/cohere-transcribe-2.0-nano (`sherpa-onnx-cohere-transcribe-2.0-nano-int8`)
//! running purely in `rten` with single-file ONNX graphs.
//!
//! `rten 0.28` external data loader rejects `.weights` files (`external_data.rs`
//! only loads `.data*` / `.onnx_data*`), so manifests here strictly require
//! self-contained single-file ONNX graphs (`encoder.int8.onnx` etc.).

use std::{fs, path::Path};

use anyhow::{bail, Context, Result};
use rten::{Model, NodeId, ValueOrView};
use rten_tensor::{prelude::*, NdTensor, Tensor};

use crate::mel::{Kind, Mel};

use super::{edge_pad, largest, pick, Names, Threads};

pub struct CohereTranscribe {
    encoder: Model,
    decoder: Option<Model>,
    joiner: Option<Model>,
    pieces: Vec<String>,
    mel: Mel,
    blank: usize,
}

/// Validates that `dir` uses self-contained ONNX weights (never `.weights`
/// external splits rejected by `rten 0.28`).
pub fn validate_single_file_assets(dir: &Path) -> Result<()> {
    if !dir.is_dir() {
        bail!("cohere model folder does not exist: {}", dir.display());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("weights") {
            bail!(
                "unsupported external .weights split in {} (rten 0.28 requires single-file ONNX assets like encoder.int8.onnx)",
                path.display()
            );
        }
    }
    Ok(())
}

fn first_existing(dir: &Path, candidates: &[&str]) -> Option<std::path::PathBuf> {
    candidates.iter().map(|c| dir.join(c)).find(|p| p.exists())
}

fn try_node(model: &Model, names: &[&str]) -> Result<NodeId> {
    for &name in names {
        if let Ok(id) = model.node_id(name) {
            return Ok(id);
        }
    }
    bail!("model missing expected tensor node in {names:?}")
}

impl CohereTranscribe {
    pub fn new(dir: &Path) -> Result<Self> {
        validate_single_file_assets(dir)?;
        let tokens_path = first_existing(dir, &["tokens.txt", "vocab.txt"])
            .context("cohere tokens.txt is missing")?;
        let list = fs::read_to_string(&tokens_path)
            .with_context(|| format!("cannot read {}", tokens_path.display()))?;
        let pieces: Vec<String> = list
            .lines()
            .filter_map(|l| l.rsplit_once(' ').or_else(|| l.split_once('\t')))
            .map(|(piece, _)| piece.replace('▁', " "))
            .collect();
        if pieces.is_empty() {
            bail!("empty tokens file in {}", tokens_path.display());
        }
        let encoder_path = first_existing(
            dir,
            &["encoder.int8.onnx", "encoder.onnx", "model.int8.onnx", "model.onnx"],
        )
        .context("cohere encoder.int8.onnx is missing")?;
        let encoder = crate::load(&encoder_path)?;
        let decoder = first_existing(dir, &["decoder.int8.onnx", "decoder.onnx"])
            .map(|p| crate::load(&p))
            .transpose()?;
        let joiner = first_existing(dir, &["joiner.int8.onnx", "joiner.onnx"])
            .map(|p| crate::load(&p))
            .transpose()?;
        let blank = pieces.len() - 1;
        Ok(CohereTranscribe {
            encoder,
            decoder,
            joiner,
            pieces,
            mel: Mel::new(Kind::Kaldi, 80),
            blank,
        })
    }

    pub(crate) fn hear(&self, sound: &[f32], names: &[String], threads: Threads) -> Result<String> {
        if sound.len() < 1600 {
            return Ok(String::new());
        }
        let padded = edge_pad(sound);
        let (frames, values) = self.mel.features(&padded);
        let features = NdTensor::from_data([1, 80, frames], values);
        let length = NdTensor::from_data([1], vec![frames as i32]);
        let e = &self.encoder;

        let x_id = try_node(e, &["x", "audio_signal", "mel", "features"])?;
        let x_lens_id = e
            .node_id("x_lens")
            .or_else(|_| e.node_id("length"))
            .or_else(|_| e.node_id("lengths"))
            .ok();

        let mut enc_inputs = vec![(x_id, features.into())];
        if let Some(len_id) = x_lens_id {
            enc_inputs.push((len_id, length.into()));
        }
        let enc_out = e.output_ids()[0];
        let [enc_val] = e.run_n(enc_inputs, [enc_out], threads())?;

        let names = Names::new(names);
        if let (Some(d), Some(j)) = (&self.decoder, &self.joiner) {
            return self.decode_transducer(d, j, enc_val, &names, threads);
        }
        self.decode_ctc(enc_val, &names)
    }

    fn decode_ctc(&self, out: rten::Value, names: &Names) -> Result<String> {
        let logits: Tensor<f32> = out.try_into()?;
        let shape = logits.shape();
        if shape.len() != 3 {
            bail!("unexpected Cohere CTC output shape {shape:?}");
        }
        let (steps, vocab) = (shape[1], shape[2]);
        let flat = logits.to_vec();
        let mut text = String::new();
        let mut prev = self.blank;
        for t in 0..steps {
            let row = &flat[t * vocab..(t + 1) * vocab];
            let token = pick(row, self.blank, names, &text, |i| {
                self.pieces.get(i).cloned().unwrap_or_default()
            });
            if token != self.blank && token != prev {
                if let Some(piece) = self.pieces.get(token) {
                    text.push_str(piece);
                }
            }
            prev = token;
        }
        Ok(text.trim().to_string())
    }

    fn decode_transducer(
        &self,
        d: &Model,
        j: &Model,
        enc_val: rten::Value,
        names: &Names,
        threads: Threads,
    ) -> Result<String> {
        let encoded: NdTensor<f32, 3> = enc_val.try_into()?;
        let steps = encoded.size(2);
        let width = encoded.size(1);
        let din = try_node(d, &["y", "targets"])?;
        let d_out_id = d.output_ids()[0];
        let jenc = try_node(j, &["encoder_outputs", "enc_out"])?;
        let jdec = try_node(j, &["decoder_outputs", "dec_out"])?;
        let jout = j.output_ids()[0];

        let mut token = self.blank as i32;
        let mut text = String::new();
        let [mut dec_out] = d.run_n(
            vec![(din, NdTensor::from_data([1, 1], vec![token]).into())],
            [d_out_id],
            threads(),
        )?;
        for t in 0..steps {
            let frame: Vec<f32> = (0..width).map(|k| encoded[[0, k, t]]).collect();
            let [logits] = j.run_n(
                vec![
                    (jenc, NdTensor::from_data([1, width, 1], frame).into()),
                    (jdec, ValueOrView::from(&dec_out)),
                ],
                [jout],
                threads(),
            )?;
            let logits: Tensor<f32> = logits.try_into()?;
            let vec = logits.to_vec();
            let tok = if vec.len() > self.pieces.len() {
                let (tokens, _) = vec.split_at(self.blank + 1);
                pick(tokens, self.blank, names, &text, |i| self.pieces[i].clone())
            } else {
                largest(&vec)
            };
            if tok != self.blank && tok < self.pieces.len() {
                text.push_str(&self.pieces[tok]);
                token = tok as i32;
                let [next_dec] = d.run_n(
                    vec![(din, NdTensor::from_data([1, 1], vec![token]).into())],
                    [d_out_id],
                    threads(),
                )?;
                dec_out = next_dec;
            }
        }
        Ok(text.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_file_manifest_rejects_split_weights_file() {
        let dir = std::env::temp_dir().join(format!("cohere-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("encoder.int8.onnx"), b"").unwrap();
        fs::write(dir.join("encoder.weights"), b"split").unwrap();
        let err = validate_single_file_assets(&dir).unwrap_err();
        assert!(err.to_string().contains(".weights"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
