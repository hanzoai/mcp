//! How likely a block of sound is speech (Silero, MIT).

use std::path::Path;

use anyhow::Result;
use rten::{Model, NodeId};
use rten_tensor::{prelude::*, NdTensor};

use crate::turn::FRAME;

pub struct Vad {
    model: Model,
    inputs: [NodeId; 3],
    outputs: [NodeId; 3],
    h: NdTensor<f32, 3>,
    c: NdTensor<f32, 3>,
}

impl Vad {
    /// `silero_vad.onnx`, the 16 kHz branch of version 4.
    pub fn new(path: &Path) -> Result<Self> {
        let model = crate::load(path)?;
        let id = |name: &str| model.node_id(name);
        Ok(Vad {
            inputs: [id("x")?, id("h")?, id("c")?],
            outputs: [id("prob")?, id("new_h")?, id("new_c")?],
            h: NdTensor::zeros([2, 1, 64]),
            c: NdTensor::zeros([2, 1, 64]),
            model,
        })
    }

    pub fn reset(&mut self) {
        self.h.fill(0.0);
        self.c.fill(0.0);
    }

    /// Takes `FRAME` samples.
    pub fn speech(&mut self, frame: &[f32]) -> Result<f32> {
        let x = NdTensor::from_data([1, FRAME], frame.to_vec());
        let [prob, h, c] = self.model.run_n(
            vec![
                (self.inputs[0], x.view().into()),
                (self.inputs[1], self.h.view().into()),
                (self.inputs[2], self.c.view().into()),
            ],
            self.outputs,
            crate::one(),
        )?;
        self.h = h.try_into()?;
        self.c = c.try_into()?;
        let prob: NdTensor<f32, 2> = prob.try_into()?;
        Ok(prob[[0, 0]])
    }
}
