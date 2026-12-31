//! The microphone, through ALSA or PulseAudio, WASAPI or CoreAudio. It is open
//! only while a `Capture` lives; the sound is handed on and never written down.

use std::{fmt, sync::mpsc::Sender};

use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    ErrorKind, FromSample, SampleFormat, SizedSample,
};

/// Why voice cannot hear, in a sentence for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Permission,
    Missing,
    Unplugged,
    /// The named microphone delivers only zeros; unnamed when it is another
    /// computer's.
    Silent(String),
    Busy,
    Failed(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::Permission => {
                "Voice is not allowed to use the microphone. Allow it in the system's privacy settings."
            }
            Refusal::Missing => "There is no microphone.",
            Refusal::Unplugged => "The microphone was disconnected. Voice will use it when it is back.",
            Refusal::Silent(name) => {
                let name = if name.is_empty() { "The microphone" } else { name };
                return write!(
                    f,
                    "{name} is sending silence. Check that it is not muted and that voice may use it."
                );
            }
            Refusal::Busy => "Another program is holding the microphone.",
            Refusal::Failed(why) => return write!(f, "The microphone failed: {why}"),
        })
    }
}

impl std::error::Error for Refusal {}

impl From<cpal::Error> for Refusal {
    fn from(error: cpal::Error) -> Self {
        match error.kind() {
            ErrorKind::PermissionDenied => Refusal::Permission,
            ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => Refusal::Unplugged,
            ErrorKind::DeviceBusy => Refusal::Busy,
            _ => Refusal::Failed(error.to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Microphone {
    /// Stays the same across restarts and replugging.
    pub id: String,
    pub name: String,
    /// The one the system uses when none is picked.
    pub default: bool,
}

pub fn microphones() -> Result<Vec<Microphone>, Refusal> {
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.id().ok());
    let mut found = Vec::new();
    for device in host.input_devices()? {
        let (Ok(id), Ok(description)) = (device.id(), device.description()) else {
            continue;
        };
        found.push(Microphone {
            default: Some(&id) == default.as_ref(),
            id: id.to_string(),
            name: description.name().to_string(),
        });
    }
    if found.is_empty() {
        return Err(Refusal::Missing);
    }
    Ok(found)
}

pub enum Signal {
    /// Mono sound at the capture's rate.
    Sound(Vec<f32>),
    /// The stream is over.
    Lost(Refusal),
}

/// An open microphone. Dropping it closes it.
pub struct Capture {
    _stream: cpal::Stream,
    pub rate: u32,
    /// What the system calls the device.
    pub name: String,
}

#[cfg(target_os = "macos")]
fn permitted() -> Result<(), Refusal> {
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    // SAFETY: a plain class method with a framework constant as its argument.
    let status = unsafe {
        let Some(audio) = AVMediaTypeAudio else {
            return Ok(());
        };
        AVCaptureDevice::authorizationStatusForMediaType(audio)
    };
    // Not yet determined: opening the stream makes the system ask, and until
    // it is allowed the sound is silence.
    if status == AVAuthorizationStatus::Denied || status == AVAuthorizationStatus::Restricted {
        return Err(Refusal::Permission);
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn permitted() -> Result<(), Refusal> {
    Ok(())
}

impl Capture {
    /// Opens `id`, or the system's microphone when none is picked. A picked one
    /// that is not there is refused, never swapped for another.
    pub fn open<T: From<Signal> + Send + 'static>(
        id: Option<&str>,
        to: Sender<T>,
    ) -> Result<Self, Refusal> {
        permitted()?;
        let host = cpal::default_host();
        let device = match id {
            Some(id) => host
                .input_devices()?
                .find(|d| d.id().is_ok_and(|found| found.to_string() == id))
                .ok_or(Refusal::Unplugged)?,
            None => host.default_input_device().ok_or(Refusal::Missing)?,
        };
        let supported = device.default_input_config()?;
        let format = supported.sample_format();
        let config = supported.config();
        let stream = match format {
            SampleFormat::F32 => build::<f32, T>(&device, config, to),
            SampleFormat::I16 => build::<i16, T>(&device, config, to),
            SampleFormat::U16 => build::<u16, T>(&device, config, to),
            SampleFormat::I32 => build::<i32, T>(&device, config, to),
            SampleFormat::U8 => build::<u8, T>(&device, config, to),
            other => Err(Refusal::Failed(format!("its sample format is {other}"))),
        }?;
        stream.play()?;
        Ok(Capture {
            _stream: stream,
            rate: config.sample_rate,
            name: device
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_default(),
        })
    }
}

fn build<S, T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    to: Sender<T>,
) -> Result<cpal::Stream, Refusal>
where
    S: SizedSample,
    f32: FromSample<S>,
    T: From<Signal> + Send + 'static,
{
    let channels = usize::from(config.channels.max(1));
    let lost = to.clone();
    let mut channel = 0;
    Ok(device.build_input_stream(
        config,
        move |data: &[S], _: &cpal::InputCallbackInfo| {
            let frames: Vec<f32> = data.iter().map(|s| f32::from_sample_(*s)).collect();
            let _ = to.send(Signal::Sound(choose(&frames, channels, &mut channel)).into());
        },
        move |error: cpal::Error| {
            if !matches!(
                error.kind(),
                ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
            ) {
                let _ = lost.send(Signal::Lost(error.into()).into());
            }
        },
        None,
    )?)
}

/// The one channel the microphone is on. An interface has idle inputs, and a
/// mean over all of them would thin the voice out. `current` is kept until
/// another is 6 dB louder, so two that hear alike do not take turns.
fn choose(frames: &[f32], channels: usize, current: &mut usize) -> Vec<f32> {
    let mut power = vec![0.0f32; channels];
    for frame in frames.chunks_exact(channels) {
        for (p, s) in power.iter_mut().zip(frame) {
            *p += s * s;
        }
    }
    let loudest = (0..channels).fold(0, |a, b| if power[b] > power[a] { b } else { a });
    if power[loudest] > 4.0 * power[*current] {
        *current = loudest;
    }
    frames.chunks_exact(channels).map(|f| f[*current]).collect()
}

/// Loudness in dB under full scale, from -120.
pub fn level(sound: &[f32]) -> f32 {
    let mean = sound.iter().map(|v| v * v).sum::<f32>() / sound.len().max(1) as f32;
    (10.0 * mean.max(1e-12).log10()).max(-120.0)
}

/// Notices a microphone that delivers nothing but zeros: muted, or refused by a
/// system that answers with silence. A live one always carries some noise.
#[derive(Default)]
pub struct Deaf {
    zeros: usize,
    told: bool,
}

impl Deaf {
    /// True once when `after` samples in a row were zero.
    pub fn hears(&mut self, sound: &[f32], after: usize) -> bool {
        if sound.iter().any(|v| v.abs() > 1e-5) {
            *self = Deaf::default();
            return false;
        }
        self.zeros += sound.len();
        let tell = self.zeros >= after && !self.told;
        self.told |= tell;
        tell
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_is_told_once_and_again_after_sound_returns() {
        let mut deaf = Deaf::default();
        assert!(!deaf.hears(&[0.0; 100], 150));
        assert!(deaf.hears(&[0.0; 100], 150));
        assert!(!deaf.hears(&[0.0; 100], 150));
        assert!(!deaf.hears(&[0.1; 10], 150));
        assert!(deaf.hears(&[0.0; 200], 150));
    }

    #[test]
    fn a_silent_microphone_is_named() {
        let said = Refusal::Silent("USB Audio".into()).to_string();
        assert!(said.starts_with("USB Audio is sending silence."), "{said}");
        let said = Refusal::Silent(String::new()).to_string();
        assert!(said.starts_with("The microphone is sending"), "{said}");
    }

    #[test]
    fn the_live_channel_of_many_is_heard_alone() {
        let mut channel = 0;
        let frames = [0.0, 0.0, 0.5, 0.0, 0.0, 0.0, -0.5, 0.0];
        assert_eq!(choose(&frames, 4, &mut channel), [0.5, -0.5]);
        // One barely louder does not take over.
        assert_eq!(choose(&[0.0, 0.0, 0.4, 0.5], 4, &mut channel), [0.4]);
    }

    #[test]
    fn levels_are_in_decibels_under_full_scale() {
        assert!((level(&[1.0; 64]) - 0.0).abs() < 1e-3);
        assert!((level(&[0.1; 64]) + 20.0).abs() < 1e-3);
        assert_eq!(level(&[0.0; 64]), -120.0);
    }
}
