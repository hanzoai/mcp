//! Qwen3-TTS over local / loopback OpenAI-compatible `/v1/audio/speech`.

use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

use anyhow::{bail, Context, Result};

use crate::Language;

use super::{Manner, Speech};

const DEFAULT_URL: &str = "http://127.0.0.1:1234";

pub struct Qwen3Tts {
    base_url: String,
}

impl Qwen3Tts {
    pub fn new(base_url: Option<&str>) -> Result<Self> {
        let url = base_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_URL)
            .trim_end_matches('/')
            .to_string();
        Ok(Qwen3Tts { base_url: url })
    }

    pub fn say(&self, text: &str, _language: Language, manner: Manner) -> Result<Speech> {
        let (host_port, prefix) = crate::hear::qwen::parse_http_url(&self.base_url)?;
        let path = if prefix.ends_with("/v1/audio/speech") {
            prefix
        } else {
            format!("{prefix}/v1/audio/speech")
        };
        let voice = format!("v{}", manner.voice);
        let body = serde_json::json!({
            "model": "default",
            "input": text,
            "voice": voice,
            "speed": manner.speed,
            "response_format": "wav",
        })
        .to_string();
        let mut stream = TcpStream::connect(&host_port)
            .with_context(|| format!("cannot connect to Qwen3-TTS at {host_port}"))?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;

        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(req.as_bytes())?;
        stream.flush()?;

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw)?;
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .context("invalid HTTP response from Qwen3-TTS")?;
        let head = String::from_utf8_lossy(&raw[..split]);
        let status: u16 = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(500);
        let payload = &raw[split + 4..];
        if status >= 400 {
            bail!(
                "Qwen3-TTS returned HTTP {status}: {}",
                String::from_utf8_lossy(payload).trim()
            );
        }
        decode_wav_pcm(payload)
    }
}

fn decode_wav_pcm(bytes: &[u8]) -> Result<Speech> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("Qwen3-TTS did not return a valid RIFF/WAVE payload");
    }
    let mut pos = 12usize;
    let mut rate = 24_000u32;
    let mut channels = 1u16;
    let mut bits = 16u16;
    let mut audio_format = 1u16;
    let mut data: &[u8] = &[];
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let start = pos + 8;
        let end = start.saturating_add(size).min(bytes.len());
        if id == b"fmt " && end - start >= 16 {
            audio_format = u16::from_le_bytes(bytes[start..start + 2].try_into().unwrap());
            channels = u16::from_le_bytes(bytes[start + 2..start + 4].try_into().unwrap());
            rate = u32::from_le_bytes(bytes[start + 4..start + 8].try_into().unwrap());
            bits = u16::from_le_bytes(bytes[start + 14..start + 16].try_into().unwrap());
        } else if id == b"data" {
            data = &bytes[start..end];
            break;
        }
        pos = end + (size % 2);
    }
    let ch = usize::from(channels.max(1));
    let sound = match (audio_format, bits) {
        (3, 32) => data
            .chunks_exact(4 * ch)
            .map(|frame| f32::from_le_bytes(frame[0..4].try_into().unwrap()))
            .collect(),
        (_, 16) => data
            .chunks_exact(2 * ch)
            .map(|frame| f32::from(i16::from_le_bytes(frame[0..2].try_into().unwrap())) / 32768.0)
            .collect(),
        _ => bail!("unsupported WAV format={audio_format} bits={bits}"),
    };
    Ok(Speech { sound, rate })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};

    #[test]
    fn posts_to_local_speech_endpoint_and_decodes_wav() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let wav = crate::hear::wav_pcm16(&vec![0.25f32; 2400], 24_000);
        let handle = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = vec![0u8; 4096];
            let n = conn.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            assert!(req.contains("POST /v1/audio/speech HTTP/1.1"));
            assert!(req.contains("\"input\":\"Hello world\""));
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\n\r\n",
                wav.len()
            );
            conn.write_all(head.as_bytes()).unwrap();
            conn.write_all(&wav).unwrap();
        });
        let tts = Qwen3Tts::new(Some(&format!("http://{addr}"))).unwrap();
        let speech = tts.say("Hello world", Language::En, Manner::default()).unwrap();
        assert_eq!(speech.rate, 24_000);
        assert_eq!(speech.sound.len(), 2400);
        assert!((speech.sound[0] - 0.25).abs() < 1e-3);
        handle.join().unwrap();
    }
}
