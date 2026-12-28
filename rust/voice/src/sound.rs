//! Sound carried between computers: a computer's own sound and its microphone
//! out to the person, the person's voice back to its speaker. A packet is 20 ms:
//! the mark, the source, a sequence number and 16-bit little-endian samples.

use std::sync::{Arc, Mutex};

use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    ErrorKind, FromSample, SampleFormat, SizedSample,
};

use crate::{echo::Echo, mel::Resampler, mic::Refusal, speaker::Speaker, RATE};

/// The first byte of a packet; an event in words starts with `{`.
pub const MARK: u8 = 0x01;
const HEAD: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// What the computer is playing: 48 kHz, two channels.
    Speaker,
    /// What its microphone hears, and a person's voice: 16 kHz, one channel.
    Microphone,
}

impl Source {
    pub fn rate(self) -> u32 {
        match self {
            Source::Speaker => 48_000,
            Source::Microphone => RATE,
        }
    }

    pub fn channels(self) -> usize {
        match self {
            Source::Speaker => 2,
            Source::Microphone => 1,
        }
    }

    /// Samples in one packet, all channels.
    fn samples(self) -> usize {
        self.rate() as usize / 50 * self.channels()
    }
}

/// One packet, taken apart.
#[derive(Debug, PartialEq)]
pub struct Packet {
    pub source: Source,
    pub seq: u32,
    pub sound: Vec<f32>,
}

fn pack(source: Source, seq: u32, sound: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEAD + 2 * sound.len());
    bytes.extend([MARK, source as u8]);
    bytes.extend(seq.to_le_bytes());
    for &sample in sound {
        bytes.extend(((sample.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    bytes
}

/// What the bytes say, or nothing if they are no packet: they come from
/// another computer.
pub fn unpack(bytes: &[u8]) -> Option<Packet> {
    let (head, body) = bytes.split_at_checked(HEAD)?;
    let source = match head {
        [MARK, 0, ..] => Source::Speaker,
        [MARK, 1, ..] => Source::Microphone,
        _ => return None,
    };
    if body.len() != 2 * source.samples() {
        return None;
    }
    let sound = body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| f32::from(i16::from_le_bytes(b)) / 32767.0)
        .collect();
    Some(Packet {
        source,
        seq: u32::from_le_bytes(head[2..].try_into().ok()?),
        sound,
    })
}

/// Cuts a stream of sound into numbered packets.
struct Cut {
    source: Source,
    seq: u32,
    held: Vec<f32>,
}

impl Cut {
    fn new(source: Source) -> Self {
        Cut {
            source,
            seq: 0,
            held: Vec::new(),
        }
    }

    fn push(&mut self, sound: &[f32], send: &mut impl FnMut(Vec<u8>)) {
        self.held.extend_from_slice(sound);
        while self.held.len() >= self.source.samples() {
            let part: Vec<f32> = self.held.drain(..self.source.samples()).collect();
            send(pack(self.source, self.seq, &part));
            self.seq = self.seq.wrapping_add(1);
        }
    }
}

/// Any device's frames made into what a source carries.
struct Shape {
    from: usize,
    to: usize,
    resamplers: Vec<Resampler>,
}

impl Shape {
    fn new(rate: u32, channels: usize, source: Source) -> Self {
        Shape {
            from: channels.max(1),
            to: source.channels(),
            resamplers: (0..source.channels())
                .map(|_| Resampler::new(rate, source.rate()))
                .collect(),
        }
    }

    fn push(&mut self, data: &[f32]) -> Vec<f32> {
        let (from, to) = (self.from, self.to);
        let channels: Vec<Vec<f32>> = self
            .resamplers
            .iter_mut()
            .enumerate()
            .map(|(channel, resampler)| {
                let taken: Vec<f32> = data
                    .chunks_exact(from)
                    .map(|frame| match to {
                        1 => frame.iter().sum::<f32>() / from as f32,
                        _ => frame[channel.min(from - 1)],
                    })
                    .collect();
                resampler.push(&taken)
            })
            .collect();
        let frames = channels.iter().map(Vec::len).min().unwrap_or(0);
        (0..frames)
            .flat_map(|i| channels.iter().map(move |c| c[i]))
            .collect()
    }
}

/// A computer's sound being taken. Dropping it stops.
pub struct Tap {
    _streams: Vec<cpal::Stream>,
}

impl Tap {
    /// Takes `source` of this computer and hands `send` one packet every 20 ms.
    /// `send` runs on the sound system's thread and must not wait. What the
    /// computer itself plays is taken out of its microphone.
    pub fn open(
        source: Source,
        mut send: impl FnMut(Vec<u8>) + Send + 'static,
    ) -> Result<Self, Refusal> {
        let mut cut = Cut::new(source);
        match source {
            Source::Speaker => {
                let played = played(source, move |sound| cut.push(&sound, &mut send))?;
                Ok(Tap {
                    _streams: vec![played],
                })
            }
            Source::Microphone => {
                let echo = Arc::new(Mutex::new(Echo::default()));
                let far = echo.clone();
                // Without a way to hear what is played, the microphone is sent
                // as it is.
                let reference = played(Source::Microphone, move |sound| lock(&far).played(&sound));
                let device = cpal::default_host()
                    .default_input_device()
                    .ok_or(Refusal::Missing)?;
                let config = device.default_input_config()?;
                let heard = listen(&device, config, source, move |sound| {
                    let clean = lock(&echo).heard(&sound);
                    cut.push(&clean, &mut send);
                })?;
                Ok(Tap {
                    _streams: reference.into_iter().chain([heard]).collect(),
                })
            }
        }
    }
}

fn lock<T>(held: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    held.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the default speaker plays, shaped as `source` carries it.
pub(crate) fn played(
    source: Source,
    take: impl FnMut(Vec<f32>) + Send + 'static,
) -> Result<cpal::Stream, Refusal> {
    let refused = || Refusal::Failed("this computer's own sound cannot be heard here".into());
    let host = cpal::default_host();
    let speaker = host.default_output_device().ok_or_else(refused)?;
    // PulseAudio and PipeWire give each speaker a source that hears it.
    #[cfg(target_os = "linux")]
    let (device, config) = {
        let monitor = format!("{}.monitor", speaker.id()?);
        let device = host
            .input_devices()?
            .find(|d| d.id().is_ok_and(|id| id.to_string() == monitor))
            .ok_or_else(refused)?;
        let config = device.default_input_config()?;
        (device, config)
    };
    // WASAPI and CoreAudio record a speaker when it is opened for input.
    #[cfg(not(target_os = "linux"))]
    let (device, config) = {
        let config = speaker.default_output_config()?;
        (speaker, config)
    };
    listen(&device, config, source, take)
}

fn listen(
    device: &cpal::Device,
    supported: cpal::SupportedStreamConfig,
    source: Source,
    take: impl FnMut(Vec<f32>) + Send + 'static,
) -> Result<cpal::Stream, Refusal> {
    let config = supported.config();
    let shape = Shape::new(config.sample_rate, usize::from(config.channels), source);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(device, config, shape, take),
        SampleFormat::I16 => build::<i16>(device, config, shape, take),
        SampleFormat::U16 => build::<u16>(device, config, shape, take),
        SampleFormat::I32 => build::<i32>(device, config, shape, take),
        SampleFormat::U8 => build::<u8>(device, config, shape, take),
        other => Err(Refusal::Failed(format!("its sample format is {other}"))),
    }?;
    stream.play()?;
    Ok(stream)
}

fn build<S>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut shape: Shape,
    mut take: impl FnMut(Vec<f32>) + Send + 'static,
) -> Result<cpal::Stream, Refusal>
where
    S: SizedSample,
    f32: FromSample<S>,
{
    Ok(device.build_input_stream(
        config,
        move |data: &[S], _: &cpal::InputCallbackInfo| {
            let data: Vec<f32> = data.iter().map(|s| f32::from_sample_(*s)).collect();
            take(shape.push(&data));
        },
        |error: cpal::Error| {
            if !matches!(
                error.kind(),
                ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
            ) {
                eprintln!("sound: {error}");
            }
        },
        None,
    )?)
}

/// Another computer's sound, or a person's voice, played on this one.
pub struct Out {
    speaker: Speaker,
    shapes: [Option<[Resampler; 2]>; 2],
}

/// Sound still waiting to be played beyond this is old: it is dropped.
const LATE: f32 = 0.2;

impl Out {
    pub fn open() -> Result<Self, Refusal> {
        let (to, _) = std::sync::mpsc::channel::<crate::speaker::Played>();
        Ok(Out {
            speaker: Speaker::open(to)?,
            shapes: [None, None],
        })
    }

    /// Plays one packet. Anything else is left alone.
    pub fn play(&mut self, packet: &[u8]) {
        let Some(packet) = unpack(packet) else {
            return;
        };
        let (from, to) = (packet.source.rate(), self.speaker.rate());
        let [left, right] = self.shapes[packet.source as usize]
            .get_or_insert_with(|| [Resampler::new(from, to), Resampler::new(from, to)]);
        let channels = packet.source.channels();
        let side = |of: usize| -> Vec<f32> {
            packet
                .sound
                .chunks_exact(channels)
                .map(|f| f[of.min(channels - 1)])
                .collect()
        };
        let frames: Vec<[f32; 2]> = left
            .push(&side(0))
            .into_iter()
            .zip(right.push(&side(1)))
            .map(|(l, r)| [l, r])
            .collect();
        self.speaker.queue(&frames, (LATE * to as f32) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_is_cut_into_numbered_packets_of_20_ms_and_read_back() {
        let mut cut = Cut::new(Source::Microphone);
        let mut packets = Vec::new();
        for _ in 0..7 {
            cut.push(&[0.25; 100], &mut |p| packets.push(p));
        }
        assert_eq!(packets.len(), 2);
        let read: Vec<Packet> = packets.iter().map(|p| unpack(p).unwrap()).collect();
        assert_eq!(read.iter().map(|p| p.seq).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(read[0].source, Source::Microphone);
        assert_eq!(read[0].sound.len(), 320);
        assert!((read[0].sound[0] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn what_is_not_a_packet_is_nothing() {
        let good = pack(Source::Speaker, 3, &[0.0; 1920]);
        assert!(unpack(&good).is_some());
        for bad in [
            &good[..good.len() - 1],
            &good[..3],
            b"{\"event\":1}".as_slice(),
        ] {
            assert!(unpack(bad).is_none());
        }
        let mut unknown = good.clone();
        unknown[1] = 9;
        assert!(unpack(&unknown).is_none());
    }

    #[test]
    fn a_devices_channels_become_the_sources() {
        let mut mono = Shape::new(16_000, 2, Source::Microphone);
        let mixed = mono.push(&[0.2, 0.4, 0.6, 0.8]);
        assert_eq!(mixed.len(), 2);
        assert!((mixed[0] - 0.3).abs() < 1e-6 && (mixed[1] - 0.7).abs() < 1e-6);
        let mut wide = Shape::new(48_000, 1, Source::Speaker);
        assert_eq!(wide.push(&[0.1, 0.2]), [0.1, 0.1, 0.2, 0.2]);
    }
}
