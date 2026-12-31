//! "Hey Hanzo", or the name alone when asked, found by a 3 MB keyword model (sherpa-onnx gigaspeech,
//! Apache-2.0) that runs only while someone is speaking.

use std::path::Path;

use anyhow::{Context, Result};
use rten::{DataType, Dimension, Model, NodeId, Value, ValueOrView, ValueType};
use rten_tensor::{prelude::*, NdTensor, Tensor};

use crate::{
    mel::{Kind, Mel},
    turn::FRAME,
};

pub const PHRASE: &str = "Hey Hanzo";
/// The ways the model's tokens may spell the phrase.
const SPELLINGS: &[&[&str]] = &[
    &["▁HE", "Y", "▁HA", "N", "Z", "O"],
    &["▁HE", "Y", "▁", "H", "AN", "Z", "O"],
];
/// The ways they may spell the name by itself.
const NAME: &[&[&str]] = &[&["▁HA", "N", "Z", "O"], &["▁", "H", "AN", "Z", "O"]];

/// Feature frames the encoder takes at once, and how far it moves.
const CHUNK: usize = 45;
const SHIFT: usize = 32;
/// Encoder frames (40 ms) one token of the phrase may wait for the next.
const GAP: usize = 20;
const BLANK: usize = 0;

/// How likely the tokens were, as their geometric mean, before it counts.
const SURE: f32 = 0.20;

#[derive(Clone, Copy)]
struct Trail {
    /// Summed log probability of the tokens and of the blanks between them.
    score: f32,
    waited: usize,
}

/// The phrase being followed through the model's frames.
struct Follow {
    tokens: Vec<usize>,
    /// `reached[i]`: the best path that has said the first `i + 1` tokens.
    reached: Vec<Option<Trail>>,
    /// The likeliest the whole phrase has been since the last reset.
    best: f32,
}

impl Follow {
    fn new(tokens: Vec<usize>) -> Self {
        let reached = vec![None; tokens.len()];
        Follow {
            tokens,
            reached,
            best: 0.0,
        }
    }

    /// The last two tokens a path of `said` tokens ends with.
    fn context(&self, said: usize) -> [i32; 2] {
        let at = |back: usize| {
            said.checked_sub(back)
                .map_or(BLANK as i32, |i| self.tokens[i] as i32)
        };
        [at(2), at(1)]
    }

    /// One frame. `odds(context)` gives the log probability of every token after
    /// that context. True when the phrase has been said.
    fn step(
        &mut self,
        sure: f32,
        mut odds: impl FnMut([i32; 2]) -> Result<Vec<f32>>,
    ) -> Result<bool> {
        let n = self.tokens.len();
        let mut next: Vec<Option<Trail>> = vec![None; n];
        let mut keep = |i: usize, path: Trail| {
            if next[i].is_none_or(|p| path.score > p.score) {
                next[i] = Some(path);
            }
        };
        for said in 0..n {
            let path = match said {
                0 => Trail {
                    score: 0.0,
                    waited: 0,
                },
                _ => match self.reached[said - 1] {
                    Some(path) => path,
                    None => continue,
                },
            };
            let odds = odds(self.context(said))?;
            keep(
                said,
                Trail {
                    score: path.score + odds[self.tokens[said]],
                    waited: 0,
                },
            );
            if said > 0 && path.waited < GAP {
                keep(
                    said - 1,
                    Trail {
                        score: path.score + odds[BLANK],
                        waited: path.waited + 1,
                    },
                );
            }
        }
        self.reached = next;
        if let Some(path) = self.reached[n - 1] {
            self.best = self.best.max((path.score / n as f32).exp());
        }
        let done = self.reached[n - 1].is_some_and(|p| p.score >= sure.ln() * n as f32);
        if done {
            self.reached.fill(None);
        }
        Ok(done)
    }
}

pub struct Wake {
    encoder: Model,
    decoder: Model,
    joiner: Model,
    inputs: Vec<NodeId>,
    outputs: Vec<NodeId>,
    states: Vec<Value>,
    follows: Vec<Follow>,
    sound: Vec<f32>,
    mel: Mel,
}

/// Quiet put before and after speech, so the model sees its edges.
const EDGE: usize = 6_400;

impl Wake {
    /// With `alone`, the name wakes without the "Hey".
    pub fn new(dir: &Path, alone: bool) -> Result<Self> {
        let file =
            |part: &str| dir.join(format!("{part}-epoch-12-avg-2-chunk-16-left-64.int8.onnx"));
        let list =
            std::fs::read_to_string(dir.join("tokens.txt")).context("cannot read tokens.txt")?;
        let id = |token: &str| {
            list.lines()
                .filter_map(|l| l.rsplit_once(' '))
                .find(|(t, _)| *t == token)
                .and_then(|(_, i)| i.parse::<usize>().ok())
                .with_context(|| format!("the wake model has no token `{token}`"))
        };
        let follows = SPELLINGS
            .iter()
            .chain(NAME.iter().filter(|_| alone))
            .map(|s| Ok(Follow::new(s.iter().map(|t| id(t)).collect::<Result<_>>()?)))
            .collect::<Result<_>>()?;
        let encoder = crate::load(&file("encoder"))?;
        let mut wake = Wake {
            inputs: encoder.input_ids().to_vec(),
            outputs: encoder.output_ids().to_vec(),
            encoder,
            decoder: crate::load(&file("decoder"))?,
            joiner: crate::load(&file("joiner"))?,
            states: Vec::new(),
            follows,
            sound: Vec::new(),
            mel: Mel::new(Kind::Kaldi, 80),
        };
        wake.reset()?;
        Ok(wake)
    }

    /// Forgets what was heard: speech has stopped, or is about to start.
    pub fn reset(&mut self) -> Result<()> {
        self.states = self.inputs[1..]
            .iter()
            .map(|&id| {
                let info = self
                    .encoder
                    .node_info(id)
                    .context("a state of the wake model")?;
                let shape: Vec<usize> = info
                    .shape()
                    .context("a state without a shape")?
                    .iter()
                    .map(|d| match d {
                        Dimension::Fixed(n) => *n,
                        Dimension::Symbolic(_) => 1,
                    })
                    .collect();
                Ok(match info.dtype() {
                    Some(ValueType::Tensor(DataType::Int32)) => {
                        Value::Int32Tensor(Tensor::zeros(&shape))
                    }
                    _ => Value::FloatTensor(Tensor::zeros(&shape)),
                })
            })
            .collect::<Result<_>>()?;
        for follow in &mut self.follows {
            follow.reached.fill(None);
            follow.best = 0.0;
        }
        self.sound = vec![0.0; EDGE];
        Ok(())
    }

    /// Takes speech as it arrives. True when the phrase has just been said.
    pub fn hear(&mut self, sound: &[f32]) -> Result<bool> {
        self.sound.extend_from_slice(sound);
        let mut woke = false;
        // Frame 0 reaches before the buffer, so frames 1..=CHUNK are used.
        while self.sound.len() >= CHUNK * 160 + FRAME {
            let (frames, values) = self.mel.features(&self.sound[..CHUNK * 160 + FRAME]);
            let mut x = vec![0.0; CHUNK * 80];
            for t in 0..CHUNK {
                for m in 0..80 {
                    x[t * 80 + m] = values[m * frames + t + 1];
                }
            }
            self.sound.drain(..SHIFT * 160);
            woke |= self.chunk(x)?;
        }
        Ok(woke)
    }

    /// How sure the model was of the phrase, at most, since the last reset.
    pub fn best(&self) -> f32 {
        self.follows.iter().map(|f| f.best).fold(0.0, f32::max)
    }

    /// What is still held after the speech is over.
    pub fn drain(&mut self) -> Result<bool> {
        self.hear(&[0.0; EDGE + CHUNK * 160])
    }

    /// The speech is over: hears what is still held, then forgets it.
    pub fn finish(&mut self) -> Result<bool> {
        let woke = self.drain()?;
        self.reset()?;
        Ok(woke)
    }

    fn chunk(&mut self, x: Vec<f32>) -> Result<bool> {
        let mut feed: Vec<(NodeId, ValueOrView)> = vec![(
            self.inputs[0],
            NdTensor::from_data([1, CHUNK, 80], x).into(),
        )];
        feed.extend(
            self.inputs[1..]
                .iter()
                .zip(&self.states)
                .map(|(&id, state)| (id, ValueOrView::from(state))),
        );
        let mut out = self.encoder.run(feed, &self.outputs, crate::one())?;
        self.states = out.split_off(1);
        let encoded: NdTensor<f32, 3> = out.remove(0).try_into()?;

        let (decoder, joiner) = (&self.decoder, &self.joiner);
        let y = decoder.input_ids()[0];
        let [je, jd] = [joiner.input_ids()[0], joiner.input_ids()[1]];
        let mut woke = false;
        for t in 0..encoded.size(1) {
            let frame = encoded.slice((0, t)).to_vec();
            let width = frame.len();
            let frame = NdTensor::from_data([1, width], frame);
            let mut seen: Vec<([i32; 2], Vec<f32>)> = Vec::new();
            for follow in &mut self.follows {
                woke |= follow.step(SURE, |context| {
                    if let Some((_, odds)) = seen.iter().find(|(c, _)| *c == context) {
                        return Ok(odds.clone());
                    }
                    let input = NdTensor::from_data([1, 2], context.to_vec());
                    let [d] = decoder.run_n(
                        vec![(y, input.into())],
                        [decoder.output_ids()[0]],
                        crate::one(),
                    )?;
                    let [logits] = joiner.run_n(
                        vec![(je, frame.view().into()), (jd, ValueOrView::from(&d))],
                        [joiner.output_ids()[0]],
                        crate::one(),
                    )?;
                    let logits: Tensor<f32> = logits.try_into()?;
                    let odds = log_softmax(&logits.to_vec());
                    seen.push((context, odds.clone()));
                    Ok(odds)
                })?;
            }
        }
        Ok(woke)
    }
}

fn log_softmax(logits: &[f32]) -> Vec<f32> {
    let top = logits.iter().copied().fold(f32::MIN, f32::max);
    let sum: f32 = logits.iter().map(|v| (v - top).exp()).sum();
    logits.iter().map(|v| v - top - sum.ln()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames where one token is near certain: `Some(t)` says it, `None` is quiet.
    fn follow(script: &[Option<usize>]) -> bool {
        let mut follow = Follow::new(vec![1, 2, 3]);
        script.iter().any(|said| {
            follow
                .step(SURE, |_| {
                    let mut odds = vec![-9.0; 6];
                    odds[said.unwrap_or(BLANK)] = -0.05;
                    Ok(odds)
                })
                .unwrap()
        })
    }

    #[test]
    fn the_phrase_in_order_wakes_and_anything_else_does_not() {
        assert!(follow(&[Some(1), None, Some(2), None, None, Some(3)]));
        assert!(!follow(&[Some(1), Some(2), None, None]));
        assert!(!follow(&[Some(2), Some(1), Some(3)]));
        assert!(!follow(&[Some(1), Some(2), Some(4), Some(5), Some(3)]));
        let mut slow = vec![Some(1), Some(2)];
        slow.extend([None; GAP + 2]);
        slow.push(Some(3));
        assert!(!follow(&slow));
    }
}
