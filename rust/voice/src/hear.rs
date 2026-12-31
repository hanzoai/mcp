//! Speech to text. Parakeet TDT v3 (CC-BY-4.0) for the languages it knows,
//! Whisper large-v3-turbo (MIT) for Chinese and Korean, which it does not.

use std::{fs, path::Path};

use anyhow::{Context, Result};
use rten::{Model, NodeId, RunOptions, ValueOrView};
use rten_tensor::{prelude::*, NdTensor, Tensor};

use crate::{
    mel::{Kind, Mel},
    words::plain,
    Language,
};

/// How much a token that goes on spelling a known name is favoured, in logits.
const BIAS: f32 = 2.5;

pub enum Ear {
    Parakeet(Box<Parakeet>),
    Whisper(Box<Whisper>),
}

impl Ear {
    /// Loads the one model the language needs from `models`.
    pub fn new(models: &Path, language: Language) -> Result<Self> {
        Ok(match language {
            Language::Zh | Language::Ko => {
                Ear::Whisper(Box::new(Whisper::new(&models.join("whisper"), language)?))
            }
            _ => Ear::Parakeet(Box::new(Parakeet::new(&models.join("parakeet"))?)),
        })
    }

    /// The words in 16 kHz `sound`, favouring `names`: the person's own words,
    /// app names and names on the screen.
    pub fn hear(&self, sound: &[f32], names: &[String]) -> Result<String> {
        match self {
            Ear::Parakeet(p) => p.hear(sound, names, || None),
            Ear::Whisper(w) => w.hear(sound, names, || None),
        }
    }

    /// The words so far of someone still speaking, on one thread of its own.
    pub(crate) fn glance(&self, sound: &[f32], names: &[String]) -> Result<String> {
        match self {
            Ear::Parakeet(p) => p.hear(sound, names, crate::aside),
            Ear::Whisper(w) => w.hear(sound, names, crate::aside),
        }
    }
}

/// What each model run is given: which threads it takes.
type Threads = fn() -> Option<RunOptions>;

fn node(model: &Model, name: &str) -> Result<NodeId> {
    model
        .node_id(name)
        .with_context(|| format!("the model has no `{name}`"))
}

pub struct Parakeet {
    encoder: Model,
    decoder: Model,
    joiner: Model,
    pieces: Vec<String>,
    mel: Mel,
}

/// The names already spelled: lower case, one space apart.
struct Names(Vec<String>);

impl Names {
    fn new(names: &[String]) -> Self {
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
    fn continues(&self, text: &str, piece: &str) -> bool {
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

fn largest(values: &[f32]) -> usize {
    let mut best = 0;
    for (i, v) in values.iter().enumerate() {
        if *v > values[best] {
            best = i;
        }
    }
    best
}

/// The token to take: the likeliest, after favouring those that spell a name.
fn pick(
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

    fn hear(&self, sound: &[f32], names: &[String], threads: Threads) -> Result<String> {
        if sound.len() < 1600 {
            return Ok(String::new());
        }
        let names = Names::new(names);
        let blank = self.pieces.len() - 1;
        let (frames, values) = self.mel.features(sound);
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

fn base64(text: &str) -> Vec<u8> {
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

impl Whisper {
    pub fn new(dir: &Path, language: Language) -> Result<Self> {
        let list = fs::read_to_string(dir.join("tokens.txt")).context("cannot read tokens.txt")?;
        let pieces = list
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(piece, _)| base64(piece))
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

    fn hear(&self, sound: &[f32], names: &[String], threads: Threads) -> Result<String> {
        if sound.len() < 1600 {
            return Ok(String::new());
        }
        // With too little quiet after the words the model never says it is done
        // and repeats them. It takes 30 s at most.
        let mut sound = sound[..sound.len().min(29 * 16_000)].to_vec();
        let padded = (sound.len() + PAD).min(30 * 16_000);
        sound.resize(padded, 0.0);
        let (frames, values) = self.mel.features(&sound);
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

    #[test]
    fn base64_and_loops() {
        assert_eq!(base64("IHRoYXQ="), b" that");
        assert!(looping(&[5, 6, 5, 6, 5, 6]));
        assert!(!looping(&[5, 6, 7, 5, 6]));
    }
}
