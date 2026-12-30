//! Pictures read from PNG, and a stand-in model that proves a harness without
//! an engine.

#![allow(dead_code)]

use hanzo_computer::Shot;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;

pub fn png(path: &Path) -> anyhow::Result<Shot> {
    let mut decoder = png::Decoder::new(std::fs::File::open(path)?);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let mut data = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut data)?;
    data.truncate(info.buffer_size());
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data,
        png::ColorType::Rgb => data
            .chunks(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data
            .chunks(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => anyhow::bail!("{}: palette was not expanded", path.display()),
    };
    Ok(Shot {
        w: info.width,
        h: info.height,
        rgba,
    })
}

/// A server on this machine that answers as hanzod does: it chooses no control
/// and points at `(x, y)`. It returns its address. Timings against it measure
/// the harness and the engine's own work, never a model.
pub fn stub(x: i64, y: i64) -> anyhow::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut data = Vec::new();
            let mut buffer = [0u8; 65536];
            let request = loop {
                let Ok(n) = stream.read(&mut buffer) else {
                    break None;
                };
                data.extend_from_slice(&buffer[..n]);
                let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                    if n == 0 {
                        break None;
                    }
                    continue;
                };
                let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|l| {
                        l.strip_prefix("content-length:")?
                            .trim()
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap_or(0);
                if data.len() - end - 4 >= length || n == 0 {
                    break Some((head, data[end + 4..].to_vec()));
                }
            };
            let Some((head, body)) = request else {
                continue;
            };
            let reply = if head.contains("/engine/status") {
                json!({"active_models": [{"id": "stub", "loaded": true, "accepts": ["text", "image"]}]})
            } else if head.contains("/models ") {
                json!({"data": [{"id": "stub", "loaded": true}]})
            } else {
                let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let pointing = sent["response_format"]["json_schema"]["schema"]["properties"]
                    ["found"]
                    .is_object();
                let said = match pointing {
                    true => json!({"found": true, "x": x, "y": y}),
                    false => json!({"id": "none"}),
                };
                json!({"choices": [{"message": {"content": said.to_string()}}]})
            };
            let body = reply.to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        }
    });
    Ok(url)
}
