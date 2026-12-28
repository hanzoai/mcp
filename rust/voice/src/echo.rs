//! Takes what the speaker plays out of what the microphone hears, so voice
//! does not answer itself.

use sonora::{
    config::{EchoCanceller, EchoCanceller3Config, HighPassFilter, NoiseSuppression},
    AudioProcessing, Config, StreamConfig,
};

/// 10 ms at 16 kHz, the only block the canceller takes.
pub const BLOCK: usize = 160;

pub struct Echo {
    apm: AudioProcessing,
    far: Vec<f32>,
    near: Vec<f32>,
    /// Blocks since anything but silence was played.
    since: usize,
}

/// The canceller rests once nothing has been played for a second.
const TAIL: usize = 100;

impl Default for Echo {
    fn default() -> Self {
        let config = Config {
            echo_canceller: Some(EchoCanceller::default()),
            high_pass_filter: Some(HighPassFilter::default()),
            // What the canceller leaves of a reply is quiet and formless;
            // without this it still reads as a person.
            noise_suppression: Some(NoiseSuppression::default()),
            ..Config::default()
        };
        let stream = StreamConfig::new(crate::RATE, 1);
        // A speaker beside the microphone is loud in it and its room rings on:
        // the canceller is told so, and not to spare what it takes for a voice
        // near by.
        let mut room = EchoCanceller3Config::default();
        room.ep_strength.default_gain = 4.0;
        room.ep_strength.default_len = 0.9;
        room.ep_strength.nearend_len = 0.9;
        room.suppressor.nearend_tuning.mask_lf = room.suppressor.normal_tuning.mask_lf.clone();
        room.suppressor.nearend_tuning.mask_hf = room.suppressor.normal_tuning.mask_hf.clone();
        let apm = AudioProcessing::builder()
            .config(config)
            .echo_canceller3_config(room)
            .capture_config(stream)
            .render_config(stream)
            .build();
        Echo {
            apm,
            far: Vec::new(),
            near: Vec::new(),
            since: TAIL,
        }
    }
}

impl Echo {
    /// What is being played, at 16 kHz.
    pub fn played(&mut self, sound: &[f32]) {
        self.far.extend_from_slice(sound);
        let mut out = [0.0; BLOCK];
        while self.far.len() >= BLOCK {
            let block: Vec<f32> = self.far.drain(..BLOCK).collect();
            if block.iter().any(|&s| s != 0.0) {
                self.since = 0;
            }
            let _ = self.apm.process_render_f32(&[&block], &mut [&mut out]);
        }
    }

    /// What the microphone heard, returned without the echo. Whole blocks come
    /// back; the rest waits for the next call.
    pub fn heard(&mut self, sound: &[f32]) -> Vec<f32> {
        self.near.extend_from_slice(sound);
        if self.since >= TAIL {
            return std::mem::take(&mut self.near);
        }
        let mut clean = Vec::with_capacity(self.near.len());
        let mut out = [0.0; BLOCK];
        while self.near.len() >= BLOCK {
            let block: Vec<f32> = self.near.drain(..BLOCK).collect();
            self.since = self.since.saturating_add(1);
            match self.apm.process_capture_f32(&[&block], &mut [&mut out]) {
                Ok(()) => clean.extend_from_slice(&out),
                Err(_) => clean.extend_from_slice(&block),
            }
        }
        clean
    }
}
