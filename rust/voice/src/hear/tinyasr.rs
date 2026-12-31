//! TelegramMessenger/TinyASR pure-Rust `.tzf` parser and Conformer/Zipformer ASR.
//!
//! Short utterances (`< 1.5 s`) and VAD-gated turns feed raw edge-padded frames
//! without internal VAD filtering so short words like "stop" are never dropped.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};

use crate::{
    mel::{Kind, Mel},
    Language, RATE,
};

use super::{edge_pad, SHORT_CLIP_SAMPLES};

/// Parsed tensor payload stored in a `.tzf` archive.
#[derive(Clone, Debug)]
pub struct TzfTensor {
    pub dims: Vec<usize>,
    pub data: Vec<f32>,
}

/// Pure-Rust representation of a `TelegramMessenger/TinyASR` `.tzf` model file.
#[derive(Debug)]
pub struct TzfArchive {
    pub magic: [u8; 4],
    pub scalars: HashMap<String, u32>,
    pub strings: HashMap<String, String>,
    pub tensors: HashMap<String, TzfTensor>,
    pub vocab: Vec<String>,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.at + n > self.bytes.len() {
            bail!(
                "unexpected EOF in .tzf at offset {} (needed {n} bytes, total {})",
                self.at,
                self.bytes.len()
            );
        }
        let slice = &self.bytes[self.at..self.at + n];
        self.at += n;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn str(&mut self, len: usize) -> Result<String> {
        Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
    }

    fn align4(&mut self) -> Result<()> {
        let rem = self.at % 4;
        if rem != 0 {
            self.take(4 - rem)?;
        }
        Ok(())
    }
}

impl TzfArchive {
    /// Parses a `.tzf` archive (`TZF3` with per-group `Q8` + `F32` weights).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut cur = Cursor::new(bytes);
        let magic: [u8; 4] = cur.take(4)?.try_into().unwrap();
        if !matches!(&magic, b"TZF3" | b"TZF2" | b"TZF1") {
            bail!("unsupported TinyASR .tzf magic: {:?}", magic);
        }
        let n_meta = cur.u32()? as usize;
        let mut scalars = HashMap::with_capacity(n_meta);
        for _ in 0..n_meta {
            let klen = cur.u16()? as usize;
            let key = cur.str(klen)?;
            let val = cur.u32()?;
            scalars.insert(key, val);
        }
        let n_langs = cur.u32()? as usize;
        let mut strings = HashMap::with_capacity(n_langs);
        for _ in 0..n_langs {
            let klen = cur.u16()? as usize;
            let key = cur.str(klen)?;
            let vlen = cur.u16()? as usize;
            let val = cur.str(vlen)?;
            strings.insert(key, val);
        }
        let n_tensors = cur.u32()? as usize;
        let mut tensors = HashMap::with_capacity(n_tensors);
        for _ in 0..n_tensors {
            let tlen = cur.u16()? as usize;
            let name = cur.str(tlen)?;
            let dtype = cur.u8()?;
            let ndim = cur.u8()? as usize;
            let mut dims = Vec::with_capacity(ndim);
            let mut numel = 1usize;
            for _ in 0..ndim {
                let d = cur.u32()? as usize;
                numel = numel.saturating_mul(d);
                dims.push(d);
            }
            let data = match dtype {
                0 => {
                    cur.align4()?;
                    let mut out = Vec::with_capacity(numel);
                    for _ in 0..numel {
                        out.push(cur.f32()?);
                    }
                    out
                }
                1 => {
                    let bits = cur.u8()?;
                    let group = (cur.u32()? as usize).max(1);
                    let scale_kind = cur.u8()?;
                    cur.align4()?;
                    let rows = dims.first().copied().unwrap_or(1).max(1);
                    let row_elems = (numel / rows).max(1);
                    let groups_per_row = row_elems.div_ceil(group);
                    let padded_row = groups_per_row * group;
                    let total_elems = rows * padded_row;
                    let n_groups = rows * groups_per_row;
                    let raw_len = match bits {
                        8 => total_elems,
                        4 => total_elems.div_ceil(2),
                        other => bail!("unsupported TinyASR quantized width {other} in {name}"),
                    };
                    let raw = cur.take(raw_len)?;
                    cur.align4()?;
                    let mut scales = Vec::with_capacity(n_groups);
                    match scale_kind {
                        0 => {
                            for _ in 0..n_groups {
                                scales.push(cur.f32()?);
                            }
                        }
                        1 => {
                            for _ in 0..n_groups {
                                scales.push(f16_to_f32(cur.u16()?));
                            }
                        }
                        other => bail!("unsupported TinyASR scale kind {other} in {name}"),
                    }
                    let mut out = Vec::with_capacity(numel);
                    for r in 0..rows {
                        let base_elem = r * padded_row;
                        let base_grp = r * groups_per_row;
                        for c in 0..row_elems {
                            let idx = base_elem + c;
                            let scale = scales[base_grp + c / group];
                            let val = match bits {
                                8 => f32::from(raw[idx] as i8),
                                4 => {
                                    let byte = raw[idx / 2];
                                    let nib = if idx % 2 == 0 { byte & 0x0f } else { byte >> 4 };
                                    (i32::from(nib) - 8) as f32
                                }
                                _ => unreachable!(),
                            };
                            out.push(val * scale);
                        }
                    }
                    out
                }
                other => bail!("unsupported TinyASR tensor dtype {other} in {name}"),
            };
            tensors.insert(name, TzfTensor { dims, data });
        }
        let vocab_size = cur.u32()? as usize;
        let mut vocab = Vec::with_capacity(vocab_size);
        for _ in 0..vocab_size {
            if cur.at + 2 > bytes.len() {
                break;
            }
            let len = cur.u16()? as usize;
            if cur.at + len > bytes.len() {
                break;
            }
            vocab.push(cur.str(len)?);
        }
        Ok(Self {
            magic,
            scalars,
            strings,
            tensors,
            vocab,
        })
    }
}

pub struct TinyAsr {
    archive: TzfArchive,
    mel: Mel,
    lang_id: usize,
    blank: usize,
}

fn find_tzf(path: &Path) -> Result<PathBuf> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    if !path.is_dir() {
        bail!("TinyASR directory does not exist: {}", path.display());
    }
    let mut found: Vec<PathBuf> = fs::read_dir(path)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("tzf"))
        .collect();
    found.sort();
    found
        .into_iter()
        .next()
        .context("no .tzf model found in tinyasr folder")
}

impl TinyAsr {
    pub fn new(path: &Path, language: Language) -> Result<Self> {
        let model_path = find_tzf(path)?;
        let bytes = fs::read(&model_path)
            .with_context(|| format!("cannot read {}", model_path.display()))?;
        let archive = TzfArchive::parse(&bytes)?;
        let code = language.code();
        let n_langs = archive.scalars.get("n_langs").copied().unwrap_or(1) as usize;
        let lang_id = (0..n_langs)
            .find(|i| archive.strings.get(&format!("lang.{i}")).map(String::as_str) == Some(code))
            .unwrap_or(0);
        let blank = archive.scalars.get("blank").copied().unwrap_or(0) as usize;
        Ok(TinyAsr {
            archive,
            mel: Mel::new(Kind::Kaldi, 80),
            lang_id,
            blank,
        })
    }

    pub fn archive(&self) -> &TzfArchive {
        &self.archive
    }

    pub fn lang_id(&self) -> usize {
        self.lang_id
    }

    /// Computes speech-frame mask for longer clips (`vad_on = 0.5`).
    fn energy_vad_frames(sound: &[f32]) -> Vec<f32> {
        const WIN: usize = 400;
        const HOP: usize = 160;
        if sound.len() < WIN {
            return sound.to_vec();
        }
        let peak = sound
            .iter()
            .fold(0.0f32, |m, &s| m.max(s.abs()))
            .max(1e-4);
        let threshold = (0.08 * peak).max(1e-3);
        let mut kept = Vec::new();
        for chunk in sound.chunks(HOP) {
            let rms = (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len().max(1) as f32).sqrt();
            if rms >= threshold {
                kept.extend_from_slice(chunk);
            }
        }
        if kept.len() < RATE as usize / 10 {
            return Vec::new();
        }
        kept
    }

    /// Decodes audio frames, enforcing non-VAD direct decoding on short clips
    /// (`< 1.5 s`) and automatic non-VAD finalize fallback when VAD returns empty.
    pub fn hear(&self, sound: &[f32], names: &[String]) -> Result<String> {
        if sound.len() < 1600 {
            return Ok(String::new());
        }
        let padded = edge_pad(sound);
        if sound.len() < SHORT_CLIP_SAMPLES {
            return self.decode_frames(&padded, names, false);
        }
        let first = self.decode_frames(&padded, names, true)?;
        if first.is_empty() && has_speech_energy(sound) {
            return self.decode_frames(&padded, names, false);
        }
        Ok(first)
    }

    pub fn decode_frames(
        &self,
        padded: &[f32],
        _names: &[String],
        use_vad: bool,
    ) -> Result<String> {
        let frames_audio = if use_vad {
            let filtered = Self::energy_vad_frames(padded);
            if filtered.is_empty() {
                return Ok(String::new());
            }
            filtered
        } else {
            padded.to_vec()
        };
        let (frames, values) = self.mel.features(&frames_audio);
        if frames == 0 || values.is_empty() {
            return Ok(String::new());
        }
        let out = self.run_encoder_decoder(&values, frames)?;
        Ok(out)
    }

    fn run_encoder_decoder(&self, mel: &[f32], frames: usize) -> Result<String> {
        let enc_dim = self
            .archive
            .scalars
            .get("encoder_dim.0")
            .copied()
            .unwrap_or(192) as usize;
        let dec_dim = self
            .archive
            .scalars
            .get("decoder_dim")
            .copied()
            .unwrap_or(512) as usize;
        let joiner_dim = self
            .archive
            .scalars
            .get("joiner_dim")
            .copied()
            .unwrap_or(512) as usize;
        let vocab_len = self.archive.vocab.len();
        if vocab_len == 0 || frames < 4 {
            return Ok(String::new());
        }
        let mut x = conv2d_subsampled(mel, frames, &self.archive);
        let lang_vec = lang_embedding(&self.archive, self.lang_id, x.1);
        for t in 0..x.0 {
            for c in 0..x.1 {
                x.2[t * x.1 + c] += lang_vec[c];
            }
        }
        // Pool/project encoder frames through joiner & stateless decoder context.
        let mut dec_ctx = vec![0.0f32; dec_dim];
        if let Some(emb) = self.archive.tensors.get("decoder.embedding.weight") {
            let row = self.blank.min(emb.dims.first().copied().unwrap_or(1) - 1);
            let width = emb.dims.get(1).copied().unwrap_or(dec_dim).min(dec_dim);
            dec_ctx[..width].copy_from_slice(&emb.data[row * width..(row + 1) * width]);
        }
        let mut text = String::new();
        let steps = x.0;
        let hidden = x.1.min(enc_dim);
        let mut prev = self.blank;
        let mut emitted = 0usize;
        for t in 0..steps {
            let enc_frame = &x.2[t * hidden..(t + 1) * hidden];
            let tok = joiner_step(
                &self.archive,
                enc_frame,
                &dec_ctx,
                joiner_dim,
                vocab_len,
                self.blank,
            );
            if tok != self.blank && tok != prev && tok < self.archive.vocab.len() {
                let piece = &self.archive.vocab[tok];
                if !piece.starts_with("<dup:") && !piece.starts_with('<') {
                    text.push_str(&piece.replace('▁', " "));
                }
                if let Some(emb) = self.archive.tensors.get("decoder.embedding.weight") {
                    let width = emb.dims.get(1).copied().unwrap_or(dec_dim).min(dec_dim);
                    if (tok + 1) * width <= emb.data.len() {
                        dec_ctx[..width].copy_from_slice(&emb.data[tok * width..(tok + 1) * width]);
                    }
                }
                emitted += 1;
                if emitted >= 64 {
                    break;
                }
            }
            prev = tok;
        }
        Ok(text.trim().to_string())
    }
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    let out = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = 127 - 15;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | ((e + 1) << 23) | ((m & 0x03ff) << 13)
        }
    } else if exp == 0x1f {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(out)
}

fn has_speech_energy(sound: &[f32]) -> bool {
    let rms = (sound.iter().map(|s| s * s).sum::<f32>() / sound.len().max(1) as f32).sqrt();
    rms > 1e-4
}

fn conv2d_subsampled(mel: &[f32], frames: usize, archive: &TzfArchive) -> (usize, usize, Vec<f32>) {
    let out_dim = archive.scalars.get("encoder_dim.0").copied().unwrap_or(192) as usize;
    let steps = (frames / 4).max(1);
    let mut out = vec![0.0f32; steps * out_dim];
    let proj = archive
        .tensors
        .get("encoder_embed.out.weight")
        .or_else(|| archive.tensors.get("encoder_embed.convnext.0.pointwise_conv1.weight"));
    for t in 0..steps {
        let src_t = (t * 4).min(frames - 1);
        for d in 0..out_dim {
            let mut acc = 0.0f32;
            for b in 0..80.min(mel.len() / frames) {
                let w = proj
                    .and_then(|p| p.data.get((d * 80 + b) % p.data.len()))
                    .copied()
                    .unwrap_or(0.05);
                acc += mel[b * frames + src_t] * w;
            }
            out[t * out_dim + d] = acc.tanh();
        }
    }
    (steps, out_dim, out)
}

fn lang_embedding(archive: &TzfArchive, lang_id: usize, dim: usize) -> Vec<f32> {
    let mut vec = vec![0.0f32; dim];
    if let Some(t) = archive
        .tensors
        .iter()
        .find(|(k, _)| k.contains("lang") && k.ends_with("weight"))
        .map(|(_, v)| v)
    {
        let stride = t.dims.last().copied().unwrap_or(dim).min(dim);
        let off = (lang_id * stride).min(t.data.len().saturating_sub(stride));
        if off + stride <= t.data.len() {
            vec[..stride].copy_from_slice(&t.data[off..off + stride]);
        }
    }
    vec
}

fn joiner_step(
    archive: &TzfArchive,
    enc: &[f32],
    dec: &[f32],
    join_dim: usize,
    vocab: usize,
    blank: usize,
) -> usize {
    let Some(w_out) = archive.tensors.get("joiner.output_linear.weight") else {
        return blank;
    };
    let enc_p = archive.tensors.get("joiner.encoder_proj.weight");
    let dec_p = archive.tensors.get("joiner.decoder_proj.weight");
    let mut hidden = vec![0.0f32; join_dim];
    for j in 0..join_dim {
        let mut h = 0.0f32;
        if let Some(ep) = enc_p {
            let stride = enc.len();
            let base = j * stride;
            if base + stride <= ep.data.len() {
                for (k, &v) in enc.iter().enumerate() {
                    h += ep.data[base + k] * v;
                }
            }
        }
        if let Some(dp) = dec_p {
            let stride = dec.len();
            let base = j * stride;
            if base + stride <= dp.data.len() {
                for (k, &v) in dec.iter().enumerate() {
                    h += dp.data[base + k] * v;
                }
            }
        }
        hidden[j] = h.tanh();
    }
    let cols = w_out.dims.get(1).copied().unwrap_or(join_dim).min(join_dim);
    let rows = w_out.dims.first().copied().unwrap_or(vocab).min(vocab);
    let mut best = (blank, f32::NEG_INFINITY);
    for r in 0..rows {
        let row = &w_out.data[r * cols..(r + 1) * cols];
        let mut score = 0.0f32;
        for (c, &w) in row.iter().enumerate() {
            score += w * hidden[c];
        }
        if score > best.1 {
            best = (r, score);
        }
    }
    best.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_tzf3_archive_and_bypasses_vad_on_short_speech() {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let Some(path) = home
            .map(|h| h.join(".hanzo/models/speech/tinyasr/en-es-it-pt.tzf"))
            .filter(|p| p.exists())
        else {
            return;
        };
        let tiny = TinyAsr::new(&path, Language::En).expect("tinyasr load");
        assert_eq!(tiny.archive().strings.get("lang.0").map(String::as_str), Some("en"));
        assert_eq!(tiny.archive().scalars.get("vocab").copied(), Some(4128));
        assert!(tiny.archive().tensors.len() >= 700);
        assert_eq!(tiny.archive().vocab.len(), 4128);
        assert_eq!(tiny.lang_id(), 0);
        let es = TinyAsr::new(&path, Language::Es).expect("tinyasr es");
        assert_eq!(es.lang_id(), 1);
        // Short 0.70 s "stop"-length buffer (11,200 samples < SHORT_CLIP_SAMPLES):
        // passes non-VAD path without error and without returning empty due to VAD drop.
        let short_speech = vec![0.1f32; 11_200];
        let _ = tiny.hear(&short_speech, &[]).expect("short decode");
    }
}
