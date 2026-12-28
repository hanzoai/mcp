//! Plays a spoken reply and can be cut off at any moment.

use std::{
    collections::VecDeque,
    sync::{mpsc::Sender, Arc, Mutex},
};

use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    ErrorKind, FromSample, SampleFormat, SizedSample,
};

use crate::{
    mel::{resample, Resampler},
    mic::Refusal,
};

struct Line {
    queue: VecDeque<f32>,
    playing: bool,
}

pub enum Played {
    /// Sound that just went to the speaker, at 16 kHz, for echo removal.
    Sound(Vec<f32>),
    /// The reply has been played to its end.
    Done,
    /// The speaker is gone; open another.
    Lost(Refusal),
}

/// The system's speaker, open while this lives.
pub struct Speaker {
    _stream: cpal::Stream,
    rate: u32,
    line: Arc<Mutex<Line>>,
}

impl Speaker {
    pub fn open<T: From<Played> + Send + 'static>(to: Sender<T>) -> Result<Self, Refusal> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| Refusal::Failed("there is no speaker".into()))?;
        let supported = device.default_output_config()?;
        let format = supported.sample_format();
        let config = supported.config();
        let line = Arc::new(Mutex::new(Line {
            queue: VecDeque::new(),
            playing: false,
        }));
        let stream = match format {
            SampleFormat::F32 => build::<f32, T>(&device, config, line.clone(), to),
            SampleFormat::I16 => build::<i16, T>(&device, config, line.clone(), to),
            SampleFormat::U16 => build::<u16, T>(&device, config, line.clone(), to),
            SampleFormat::I32 => build::<i32, T>(&device, config, line.clone(), to),
            SampleFormat::U8 => build::<u8, T>(&device, config, line.clone(), to),
            other => Err(Refusal::Failed(format!("its sample format is {other}"))),
        }?;
        stream.play()?;
        Ok(Speaker {
            _stream: stream,
            rate: config.sample_rate,
            line,
        })
    }

    pub fn play(&self, sound: &[f32], rate: u32) {
        let sound = resample(sound, rate, self.rate);
        let mut line = lock(&self.line);
        line.queue.extend(sound);
        line.playing = true;
    }

    /// Stops the reply where it is.
    pub fn cut(&self) {
        let mut line = lock(&self.line);
        line.queue.clear();
        line.playing = false;
    }

    pub fn playing(&self) -> bool {
        lock(&self.line).playing
    }
}

fn lock(line: &Mutex<Line>) -> std::sync::MutexGuard<'_, Line> {
    line.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn build<S, T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    line: Arc<Mutex<Line>>,
    to: Sender<T>,
) -> Result<cpal::Stream, Refusal>
where
    S: SizedSample + FromSample<f32>,
    T: From<Played> + Send + 'static,
{
    let channels = usize::from(config.channels.max(1));
    let mut reference = Resampler::new(config.sample_rate, crate::RATE);
    let lost = to.clone();
    Ok(device.build_output_stream(
        config,
        move |data: &mut [S], _: &cpal::OutputCallbackInfo| {
            let mut played = Vec::with_capacity(data.len() / channels);
            let mut done = false;
            {
                let mut line = lock(&line);
                for frame in data.chunks_mut(channels) {
                    let next = line.queue.pop_front();
                    let value = next.unwrap_or(0.0);
                    played.push(value);
                    frame.fill(S::from_sample_(value));
                }
                if line.playing && line.queue.is_empty() {
                    line.playing = false;
                    done = true;
                }
            }
            let _ = to.send(Played::Sound(reference.push(&played)).into());
            if done {
                let _ = to.send(Played::Done.into());
            }
        },
        move |error: cpal::Error| {
            if !matches!(
                error.kind(),
                ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
            ) {
                let _ = lost.send(Played::Lost(error.into()).into());
            }
        },
        None,
    )?)
}
