//! How likely a block of sound is speech (Silero v4 and v5, MIT).

use std::path::Path;

use anyhow::Result;
use rten::{Model, NodeId};
use rten_tensor::{prelude::*, NdTensor};

use crate::turn::FRAME;

/// Consecutive quiet blocks (~1 s at 16 kHz / 512 = 31 frames) after which the
/// Silero LSTM hidden state resets to prevent long-session drift.
pub const SILENCE_RESET_FRAMES: usize = crate::RATE as usize / FRAME;
const SILENCE_RESET_PROB: f32 = 0.35;
const V5_CONTEXT: usize = 64;

enum Version {
    V4 {
        inputs: [NodeId; 3],
        outputs: [NodeId; 3],
        h: NdTensor<f32, 3>,
        c: NdTensor<f32, 3>,
    },
    V5 {
        input: NodeId,
        state_in: NodeId,
        sr: Option<NodeId>,
        output: NodeId,
        state_out: NodeId,
        state: NdTensor<f32, 3>,
        context: [f32; V5_CONTEXT],
    },
}

pub struct Vad {
    model: Model,
    version: Version,
    quiet_frames: usize,
    resets: u64,
}

impl Vad {
    /// `silero_vad.onnx`, auto-detecting Silero v5 (`state` `[2, 1, 128]`) or
    /// v4 (`h`, `c` `[2, 1, 64]`) 16 kHz graphs.
    pub fn new(path: &Path) -> Result<Self> {
        let model = crate::load(path)?;
        let id = |name: &str| model.node_id(name);
        let version = if let Ok(state_in) = id("state") {
            let state_out = id("stateN").or_else(|_| id("hn"))?;
            Version::V5 {
                input: id("input").or_else(|_| id("x"))?,
                state_in,
                sr: id("sr").ok(),
                output: id("output").or_else(|_| id("prob"))?,
                state_out,
                state: NdTensor::zeros([2, 1, 128]),
                context: [0.0; V5_CONTEXT],
            }
        } else {
            Version::V4 {
                inputs: [id("x")?, id("h")?, id("c")?],
                outputs: [id("prob")?, id("new_h")?, id("new_c")?],
                h: NdTensor::zeros([2, 1, 64]),
                c: NdTensor::zeros([2, 1, 64]),
            }
        };
        Ok(Vad {
            model,
            version,
            quiet_frames: 0,
            resets: 0,
        })
    }

    pub fn reset(&mut self) {
        self.quiet_frames = 0;
        match &mut self.version {
            Version::V4 { h, c, .. } => {
                h.fill(0.0);
                c.fill(0.0);
            }
            Version::V5 { state, context, .. } => {
                state.fill(0.0);
                context.fill(0.0);
            }
        }
    }

    /// Number of automatic silence-triggered LSTM resets so far.
    pub fn quiet_resets(&self) -> u64 {
        self.resets
    }

    /// Updates the silence counter with `prob` and resets hidden state after
    /// ~1 s (`SILENCE_RESET_FRAMES`) of continuous non-speech.
    pub fn observe_silence(&mut self, prob: f32) -> bool {
        if prob < SILENCE_RESET_PROB {
            self.quiet_frames += 1;
            if self.quiet_frames >= SILENCE_RESET_FRAMES {
                self.reset();
                self.resets += 1;
                return true;
            }
        } else {
            self.quiet_frames = 0;
        }
        false
    }

    /// Takes `FRAME` samples.
    pub fn speech(&mut self, frame: &[f32]) -> Result<f32> {
        let prob = match &mut self.version {
            Version::V4 {
                inputs,
                outputs,
                h,
                c,
            } => {
                let x = NdTensor::from_data([1, FRAME], frame.to_vec());
                let [prob, next_h, next_c] = self.model.run_n(
                    vec![
                        (inputs[0], x.view().into()),
                        (inputs[1], h.view().into()),
                        (inputs[2], c.view().into()),
                    ],
                    *outputs,
                    crate::one(),
                )?;
                *h = next_h.try_into()?;
                *c = next_c.try_into()?;
                let prob: NdTensor<f32, 2> = prob.try_into()?;
                prob[[0, 0]]
            }
            Version::V5 {
                input,
                state_in,
                sr,
                output,
                state_out,
                state,
                context,
            } => {
                let mut window = Vec::with_capacity(V5_CONTEXT + FRAME);
                window.extend_from_slice(context);
                window.extend_from_slice(frame);
                if frame.len() >= V5_CONTEXT {
                    context.copy_from_slice(&frame[frame.len() - V5_CONTEXT..]);
                }
                let x = NdTensor::from_data([1, V5_CONTEXT + FRAME], window);
                let sr_tensor = NdTensor::from_data([1], vec![crate::RATE as i32]);
                let mut feed = vec![
                    (*input, x.view().into()),
                    (*state_in, state.view().into()),
                ];
                if let Some(sr_id) = sr {
                    feed.push((*sr_id, sr_tensor.view().into()));
                }
                let [prob, next_state] =
                    self.model
                        .run_n(feed, [*output, *state_out], crate::one())?;
                *state = next_state.try_into()?;
                let prob: NdTensor<f32, 2> = prob.try_into()?;
                prob[[0, 0]]
            }
        };
        self.observe_silence(prob);
        Ok(prob)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_resets_hidden_state_every_second() {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let Some(model) = home
            .map(|h| h.join(".hanzo/models/speech/vad/silero_vad.onnx"))
            .filter(|p| p.exists())
        else {
            return;
        };
        let mut vad = Vad::new(&model).expect("vad");
        assert_eq!(vad.quiet_resets(), 0);
        let silent = [0.0f32; FRAME];
        for _ in 0..SILENCE_RESET_FRAMES {
            let prob = vad.speech(&silent).expect("speech");
            assert!(prob < SILENCE_RESET_PROB);
        }
        assert_eq!(vad.quiet_resets(), 1);
        for _ in 0..SILENCE_RESET_FRAMES {
            vad.speech(&silent).expect("speech");
        }
        assert_eq!(vad.quiet_resets(), 2);
    }
}
