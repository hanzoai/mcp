//! Qwen3-ASR over local / loopback OpenAI-compatible `/v1/audio/transcriptions`.

use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::{Language, RATE};

use super::{base64_encode, edge_pad, wav_pcm16};

const DEFAULT_URL: &str = "http://127.0.0.1:1234";

pub struct Qwen3Asr {
    base_url: String,
    language: Language,
}

#[derive(Deserialize)]
struct TranscriptionReply {
    text: String,
}

impl Qwen3Asr {
    pub fn new(base_url: Option<&str>, language: Language) -> Result<Self> {
        let url = base_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_URL)
            .trim_end_matches('/')
            .to_string();
        Ok(Qwen3Asr {
            base_url: url,
            language,
        })
    }

    pub(crate) fn hear(&self, sound: &[f32], _names: &[String]) -> Result<String> {
        if sound.len() < 1600 {
            return Ok(String::new());
        }
        let padded = edge_pad(sound);
        let wav = wav_pcm16(&padded, RATE);
        let encoded = base64_encode(&wav);
        let body = serde_json::json!({
            "model": "default",
            "file": encoded,
            "language": self.language.name(),
        })
        .to_string();

        let (host_port, path_prefix) = parse_http_url(&self.base_url)?;
        let path = if path_prefix.ends_with("/v1/audio/transcriptions") {
            path_prefix
        } else {
            format!("{path_prefix}/v1/audio/transcriptions")
        };

        let mut stream = TcpStream::connect(&host_port)
            .with_context(|| format!("cannot connect to Qwen3-ASR at {host_port}"))?;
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
        let response = String::from_utf8_lossy(&raw);
        let (head, payload) = response
            .split_once("\r\n\r\n")
            .context("invalid HTTP response from Qwen3-ASR")?;
        let status: u16 = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(500);
        if status >= 400 {
            bail!("Qwen3-ASR returned HTTP {status}: {}", payload.trim());
        }
        let parsed: TranscriptionReply =
            serde_json::from_str(payload.trim()).context("invalid Qwen3-ASR JSON response")?;
        Ok(parsed.text.trim().to_string())
    }
}

pub(crate) fn parse_http_url(url: &str) -> Result<(String, String)> {
    let rest = url
        .strip_prefix("http://")
        .with_context(|| format!("only loopback/local http:// URLs are supported: {url}"))?;
    let (host, path) = match rest.split_once('/') {
        Some((h, p)) => (h.to_string(), format!("/{}", p.trim_end_matches('/'))),
        None => (rest.to_string(), String::new()),
    };
    if host.is_empty() {
        bail!("missing host in URL: {url}");
    }
    Ok((host, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};

    #[test]
    fn posts_base64_wav_to_local_transcriptions_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = vec![0u8; 64 * 1024];
            let n = conn.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            assert!(req.contains("POST /v1/audio/transcriptions HTTP/1.1"));
            assert!(req.contains("\"language\":\"English\""));
            let body = r#"{"text":"open safari"}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            conn.write_all(reply.as_bytes()).unwrap();
        });
        let asr = Qwen3Asr::new(Some(&format!("http://{addr}")), Language::En).unwrap();
        let got = asr.hear(&vec![0.1f32; 3200], &[]).unwrap();
        assert_eq!(got, "open safari");
        handle.join().unwrap();
    }
}
