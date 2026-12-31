//! Parakeet TDT v3 (CC-BY-4.0) ONNX transducer ASR.

use std::{fs, path::Path};

use anyhow::{Context, Result};
use rten::{Model, ValueOrView};
use rten_tensor::{prelude::*, NdTensor, Tensor};

use crate::mel::{Kind, Mel};

use super::{edge_pad, largest, node, pick, Names, Threads};

pub struct Parakeet {
    encoder: Model,
    decoder: Model,
    joiner: Model,
    pieces: Vec<String>,
    mel: Mel,
}

impl Parakeet {
    pub fn new(dir: &Path) -> Result<Self> {
        let list = fs::read_to_string(dir.join("tokens.txt")).context("cannot read tokens.txt")?;
        let pieces = list
            .lines()
            .filter_map(|l| l.rsplit_once(' '))
            .map(|(piece, _)| piece.replace('▁', " "))
            .collect::<Vec<_>>();
        Ok(Parakeet {
            encoder: crate::load(&dir.join("encoder.int8.onnx"))?,
            decoder: crate::load(&dir.join("decoder.int8.onnx"))?,
            joiner: crate::load(&dir.join("joiner.int8.onnx"))?,
            pieces,
            mel: Mel::new(Kind::Nemo, 128),
        })
    }

    pub(crate) fn hear(&self, sound: &[f32], names: &[String], threads: Threads) -> Result<String> {
        if sound.len() < 1600 {
            return Ok(String::new());
        }
        let sound = edge_pad(sound);
        let names = Names::new(names);
        let blank = self.pieces.len() - 1;
        let (frames, values) = self.mel.features(&sound);
        let features = NdTensor::from_data([1, 128, frames], values);
        let length = NdTensor::from_data([1], vec![frames as i32]);
        let e = &self.encoder;
        let [encoded, lengths] = e.run_n(
            vec![
                (node(e, "audio_signal")?, features.into()),
                (node(e, "length")?, length.into()),
            ],
            [node(e, "outputs")?, node(e, "encoded_lengths")?],
            threads(),
        )?;
        let encoded: NdTensor<f32, 3> = encoded.try_into()?;
        let lengths: Tensor<i32> = lengths.try_into()?;
        let steps = lengths.iter().next().map_or(0, |v| *v as usize);

        let d = &self.decoder;
        let [din, dlen, dh, dc] = [
            node(d, "targets")?,
            node(d, "target_length")?,
            node(d, "states.1")?,
            node(d, "onnx::Slice_3")?,
        ];
        let outputs = [d.output_ids()[0], d.output_ids()[2], d.output_ids()[3]];
        let predict = |token: usize, h: &NdTensor<f32, 3>, c: &NdTensor<f32, 3>| -> Result<_> {
            let [out, h, c] = d.run_n(
                vec![
                    (din, NdTensor::from_data([1, 1], vec![token as i32]).into()),
                    (dlen, NdTensor::from_data([1], vec![1i32]).into()),
                    (dh, ValueOrView::from(h.view())),
                    (dc, ValueOrView::from(c.view())),
                ],
                outputs,
                threads(),
            )?;
            let out: NdTensor<f32, 3> = out.try_into()?;
            let h: NdTensor<f32, 3> = h.try_into()?;
            let c: NdTensor<f32, 3> = c.try_into()?;
            Ok((out, h, c))
        };
        let j = &self.joiner;
        let [jenc, jdec] = [node(j, "encoder_outputs")?, node(j, "decoder_outputs")?];
        let jout = j.output_ids()[0];

        let width = encoded.size(1);
        let (mut out, mut h, mut c) = predict(
            blank,
            &NdTensor::zeros([2, 1, 640]),
            &NdTensor::zeros([2, 1, 640]),
        )?;
        let mut text = String::new();
        let mut t = 0;
        let mut at_frame = 0;
        while t < steps {
            let frame: Vec<f32> = (0..width).map(|k| encoded[[0, k, t]]).collect();
            let [logits] = j.run_n(
                vec![
                    (jenc, NdTensor::from_data([1, width, 1], frame).into()),
                    (jdec, ValueOrView::from(out.view())),
                ],
                [jout],
                threads(),
            )?;
            let logits: Tensor<f32> = logits.try_into()?;
            let logits = logits.to_vec();
            let (tokens, skips) = logits.split_at(blank + 1);
            let token = pick(tokens, blank, &names, &text, |i| self.pieces[i].clone());
            let mut skip = largest(skips);
            if token != blank {
                text.push_str(&self.pieces[token]);
                (out, h, c) = predict(token, &h, &c)?;
                at_frame += 1;
            }
            // The model says how far to move; a blank or a full frame always moves.
            if skip == 0 && (token == blank || at_frame >= 10) {
                skip = 1;
            }
            if skip > 0 {
                at_frame = 0;
            }
            t += skip;
        }
        Ok(text.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_favoured_only_where_a_word_starts() {
        let names = Names::new(&["Zed".into(), "Visual Studio Code".into()]);
        assert!(names.continues("open", " Ze"));
        assert!(names.continues("open Ze", "d"));
        assert!(names.continues("open Visual", " Stu"));
        assert!(!names.continues("open ama", "ze"));
        assert!(!names.continues("open", " Z"));
        assert!(!Names::new(&[]).continues("open", " Ze"));
    }

    #[test]
    fn favouring_moves_a_close_token_and_never_a_blank() {
        let pieces = [" said", " Zed", "<blk>"];
        let names = Names::new(&["Zed".into()]);
        let pick_of = |logits: &[f32]| pick(logits, 2, &names, "open", |i| pieces[i].to_string());
        assert_eq!(pick_of(&[5.0, 4.0, 0.0]), 1);
        assert_eq!(pick_of(&[9.0, 4.0, 0.0]), 0);
        assert_eq!(pick_of(&[0.0, 4.0, 5.0]), 1);
    }
}
