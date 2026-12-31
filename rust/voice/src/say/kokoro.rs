//! Kokoro-82M (Apache-2.0) ONNX TTS for English (US/GB) and Mandarin Chinese.

use std::{collections::HashMap, fs, path::Path};

use anyhow::{bail, Context, Result};
use rten::Model;
use rten_tensor::{prelude::*, NdTensor, Tensor};

use crate::Language;

use super::{node, words32, Manner, Speech};

pub const KOKORO_RATE: u32 = 24_000;
const ENGLISH_US: [usize; 10] = [4, 8, 3, 1, 2, 5, 7, 9, 6, 0];
const ENGLISH_GB: [usize; 8] = [20, 21, 22, 23, 24, 25, 26, 27];
const MANDARIN: [usize; 8] = [45, 46, 47, 48, 49, 50, 51, 52];
const KOKORO_VOICES: usize = 54;
const LONGEST: usize = 510;

pub struct Kokoro {
    model: Model,
    symbols: HashMap<String, i32>,
    zh: HashMap<String, Vec<i32>>,
    us_en: HashMap<String, Vec<i32>>,
    gb_en: HashMap<String, Vec<i32>>,
    voices: Vec<f32>,
}

fn load_lexicon(
    path: &Path,
    symbols: &HashMap<String, i32>,
    lower_keys: bool,
) -> Result<HashMap<String, Vec<i32>>> {
    let list = fs::read_to_string(path).with_context(|| format!("{}", path.display()))?;
    let mut map = HashMap::new();
    for line in list.lines() {
        let Some((word, sounds)) = line.split_once(' ') else {
            continue;
        };
        let ids: Vec<i32> = sounds
            .split_whitespace()
            .filter_map(|s| symbols.get(s).copied())
            .collect();
        if !ids.is_empty() {
            let key = if lower_keys {
                word.to_ascii_lowercase()
            } else {
                word.to_string()
            };
            map.insert(key, ids);
        }
    }
    Ok(map)
}

impl Kokoro {
    pub fn new(dir: &Path) -> Result<Self> {
        let tokens = fs::read_to_string(dir.join("tokens.txt")).context("tokens.txt")?;
        let symbols: HashMap<String, i32> = tokens
            .lines()
            .filter_map(|l| l.rsplit_once(' '))
            .filter_map(|(s, i)| Some((s.to_string(), i.parse().ok()?)))
            .collect();
        let zh = load_lexicon(&dir.join("lexicon-zh.txt"), &symbols, false)?;
        let us_en = dir
            .join("lexicon-us-en.txt")
            .exists()
            .then(|| load_lexicon(&dir.join("lexicon-us-en.txt"), &symbols, true))
            .transpose()?
            .unwrap_or_default();
        let gb_en = dir
            .join("lexicon-gb-en.txt")
            .exists()
            .then(|| load_lexicon(&dir.join("lexicon-gb-en.txt"), &symbols, true))
            .transpose()?
            .unwrap_or_default();
        let voices = fs::read(dir.join("voices.bin")).context("voices.bin")?;
        let voices: Vec<f32> = words32(&voices).map(f32::from_le_bytes).collect();
        if voices.len() != KOKORO_VOICES * LONGEST * 256 {
            bail!("voices.bin is not the expected voices");
        }
        Ok(Kokoro {
            model: crate::load(&dir.join("model.onnx"))?,
            symbols,
            zh,
            us_en,
            gb_en,
            voices,
        })
    }

    pub fn has_english(&self) -> bool {
        !self.us_en.is_empty() || !self.gb_en.is_empty()
    }

    fn ids_zh(&self, text: &str) -> Vec<i32> {
        let chars: Vec<char> = text
            .chars()
            .map(|c| match c.to_digit(10) {
                Some(d) => ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'][d as usize],
                None => c,
            })
            .collect();
        let mut ids = Vec::new();
        let mut at = 0;
        while at < chars.len() {
            let found = (1..=8.min(chars.len() - at)).rev().find_map(|n| {
                let word: String = chars[at..at + n].iter().collect();
                self.zh.get(&word).map(|ids| (n, ids))
            });
            match found {
                Some((n, sounds)) => {
                    ids.extend(sounds);
                    at += n;
                }
                None => {
                    let mark = match chars[at] {
                        '，' | '、' => ",",
                        '。' => ".",
                        '！' => "!",
                        '？' => "?",
                        _ => "",
                    };
                    ids.extend(self.symbols.get(mark));
                    at += 1;
                }
            }
        }
        ids
    }

    fn lookup_en(&self, word: &str, prefer_gb: bool) -> Option<&[i32]> {
        let primary = if prefer_gb { &self.gb_en } else { &self.us_en };
        let fallback = if prefer_gb { &self.us_en } else { &self.gb_en };
        primary
            .get(word)
            .or_else(|| fallback.get(word))
            .map(Vec::as_slice)
    }

    fn push_en_word(&self, raw: &str, prefer_gb: bool, ids: &mut Vec<i32>) {
        // Split CamelCase boundaries ("GitHub" -> "Git", "Hub") only when whole
        // lowercase word is not already in the lexicon.
        let low = raw.to_ascii_lowercase();
        if let Some(found) = self.lookup_en(&low, prefer_gb) {
            ids.extend_from_slice(found);
            return;
        }
        let segments = split_camel_and_digits(raw);
        if segments.len() > 1 {
            for (i, seg) in segments.iter().enumerate() {
                if i > 0 {
                    if let Some(&sp) = self.symbols.get(" ") {
                        ids.push(sp);
                    }
                }
                self.push_en_word(seg, prefer_gb, ids);
            }
            return;
        }
        if let Some(digit_word) = digit_name(&low) {
            if let Some(found) = self.lookup_en(digit_word, prefer_gb) {
                ids.extend_from_slice(found);
                return;
            }
        }
        if let Some(stem) = low.strip_suffix("'s").or_else(|| low.strip_suffix('s')) {
            if stem.len() >= 2 {
                if let Some(found) = self.lookup_en(stem, prefer_gb) {
                    ids.extend_from_slice(found);
                    if let Some(&z) = self.symbols.get("z") {
                        ids.push(z);
                    }
                    return;
                }
            }
        }
        // Explicit IPA overrides for core domain names absent from MISAKI lexicons.
        let override_ipa: Option<&[&str]> = match low.as_str() {
            "hanzo" | "hanso" => Some(&["h", "ˈ", "ɑ", "n", "z", "O"]),
            _ => None,
        };
        if let Some(phonemes) = override_ipa {
            for sym in phonemes {
                if let Some(&id) = self.symbols.get(*sym) {
                    ids.push(id);
                }
            }
            return;
        }
        // Letter/digraph phonetic fallback for OOV brand/proper names (e.g. Figma, Kowalski).
        let phonemes = fallback_g2p(&low);
        for sym in phonemes {
            if let Some(&id) = self.symbols.get(sym) {
                ids.push(id);
            }
        }
    }

    fn ids_en(&self, text: &str, prefer_gb: bool) -> Vec<i32> {
        let mut ids = Vec::new();
        let space = self.symbols.get(" ").copied();
        let mut need_space = false;
        let mut word = String::new();
        let flush = |w: &mut String, out: &mut Vec<i32>, need_sp: &mut bool| {
            if w.is_empty() {
                return;
            }
            if *need_sp {
                if let Some(sp) = space {
                    out.push(sp);
                }
            }
            self.push_en_word(w, prefer_gb, out);
            w.clear();
            *need_sp = true;
        };
        for c in text.chars() {
            if c.is_alphanumeric() || (c == '\'' && !word.is_empty()) {
                let folded = match c {
                    'ż' | 'ź' | 'Ż' | 'Ź' => 'z',
                    'ą' | 'Ą' => 'a',
                    'ć' | 'Ć' => 'c',
                    'ę' | 'Ę' => 'e',
                    'ł' | 'Ł' => 'l',
                    'ń' | 'Ń' => 'n',
                    'ó' | 'Ó' => 'o',
                    'ś' | 'Ś' => 's',
                    other => other,
                };
                word.push(folded);
            } else {
                flush(&mut word, &mut ids, &mut need_space);
                let mark = match c {
                    ',' => Some(","),
                    '.' => Some("."),
                    '!' => Some("!"),
                    '?' => Some("?"),
                    ':' => Some(":"),
                    ';' => Some(";"),
                    '—' | '-' => Some("—"),
                    _ => None,
                };
                if let Some(m) = mark.and_then(|k| self.symbols.get(k)) {
                    ids.push(*m);
                    need_space = true;
                }
            }
        }
        flush(&mut word, &mut ids, &mut need_space);
        ids
    }

    pub fn say(&self, text: &str, language: Language, manner: Manner) -> Result<Speech> {
        let prefer_gb = false;
        let (mut ids, voice) = match language {
            Language::Zh => (
                self.ids_zh(text),
                MANDARIN[manner.voice % MANDARIN.len()],
            ),
            _ => {
                if !self.has_english() {
                    bail!("Kokoro English lexicon is not loaded");
                }
                let pool = if prefer_gb {
                    &ENGLISH_GB[..]
                } else {
                    &ENGLISH_US[..]
                };
                (self.ids_en(text, prefer_gb), pool[manner.voice % pool.len()])
            }
        };
        ids.truncate(LONGEST - 1);
        if ids.is_empty() {
            bail!("Kokoro cannot pronounce any of that");
        }
        let style = self.voices[(voice * LONGEST + ids.len()) * 256..][..256].to_vec();
        let mut tokens = vec![0];
        tokens.extend(ids);
        tokens.push(0);
        let m = &self.model;
        let [wave] = m.run_n(
            vec![
                (
                    node(m, "tokens")?,
                    NdTensor::from_data([1, tokens.len()], tokens).into(),
                ),
                (
                    node(m, "style")?,
                    NdTensor::from_data([1, 256], style).into(),
                ),
                (
                    node(m, "speed")?,
                    NdTensor::from_data([1], vec![manner.speed]).into(),
                ),
            ],
            [m.output_ids()[0]],
            crate::one(),
        )?;
        let wave: Tensor<f32> = wave.try_into()?;
        let sound = trim_dead_edges(&wave.to_vec(), KOKORO_RATE);
        Ok(Speech {
            sound,
            rate: KOKORO_RATE,
        })
    }
}

/// Trims excessive trailing near-zero decoder padding while keeping the full
/// leading acoustic onset and a ~60 ms trailing breath margin.
fn trim_dead_edges(sound: &[f32], rate: u32) -> Vec<f32> {
    const WIN: usize = 240;
    const THRESH: f32 = 0.004;
    let tail_margin = (rate as usize * 60) / 1000;
    let voiced = |chunk: &[f32]| {
        (chunk.iter().map(|v| v * v).sum::<f32>() / chunk.len().max(1) as f32).sqrt() >= THRESH
    };
    let Some(last) = sound.chunks(WIN).rposition(voiced) else {
        return sound.to_vec();
    };
    let end = ((last + 1) * WIN + tail_margin).min(sound.len());
    sound[..end].to_vec()
}

fn split_camel_and_digits(raw: &str) -> Vec<String> {
    if raw.len() > 1 && raw.chars().all(|c| c.is_ascii_uppercase()) {
        return raw.chars().map(|c| c.to_string()).collect();
    }
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    let mut prev_digit = false;
    for c in raw.chars() {
        let is_digit = c.is_ascii_digit();
        let is_upper = c.is_ascii_uppercase();
        if !cur.is_empty() && ((is_upper && prev_lower) || (is_digit != prev_digit)) {
            parts.push(std::mem::take(&mut cur));
        }
        cur.push(c);
        prev_lower = c.is_ascii_lowercase();
        prev_digit = is_digit;
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

fn digit_name(s: &str) -> Option<&'static str> {
    match s {
        "0" => Some("zero"),
        "1" => Some("one"),
        "2" => Some("two"),
        "3" => Some("three"),
        "4" => Some("four"),
        "5" => Some("five"),
        "6" => Some("six"),
        "7" => Some("seven"),
        "8" => Some("eight"),
        "9" => Some("nine"),
        _ => None,
    }
}

fn fallback_g2p(word: &str) -> Vec<&'static str> {
    let bytes = word.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() {
            let dig = &bytes[i..i + 2];
            let matched: Option<&[&'static str]> = match dig {
                b"ch" => Some(&["ʧ"]),
                b"sh" => Some(&["ʃ"]),
                b"th" => Some(&["θ"]),
                b"ng" => Some(&["ŋ"]),
                b"ph" => Some(&["f"]),
                b"qu" => Some(&["k", "w"]),
                b"ee" | b"ea" => Some(&["i"]),
                b"oo" => Some(&["u"]),
                _ => None,
            };
            if let Some(m) = matched {
                out.extend_from_slice(m);
                i += 2;
                continue;
            }
        }
        let single: &[&'static str] = match bytes[i] {
            b'a' => &["æ"],
            b'b' => &["b"],
            b'c' => &["k"],
            b'd' => &["d"],
            b'e' => &["ɛ"],
            b'f' => &["f"],
            b'g' => &["ɡ"],
            b'h' => &["h"],
            b'i' => &["ɪ"],
            b'j' => &["ʤ"],
            b'k' => &["k"],
            b'l' => &["l"],
            b'm' => &["m"],
            b'n' => &["n"],
            b'o' => &["ɑ"],
            b'p' => &["p"],
            b'q' => &["k"],
            b'r' => &["ɹ"],
            b's' => &["s"],
            b't' => &["t"],
            b'u' => &["ʌ"],
            b'v' => &["v"],
            b'w' => &["w"],
            b'x' => &["k", "s"],
            b'y' => &["j"],
            b'z' => &["z"],
            _ => &[],
        };
        out.extend_from_slice(single);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kokoro_synthesizes_english_and_chinese_when_models_exist() {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let Some(dir) = home
            .map(|h| h.join(".hanzo/models/speech/kokoro"))
            .filter(|p| p.join("model.onnx").exists())
        else {
            return;
        };
        let kokoro = Kokoro::new(&dir).expect("kokoro");
        assert!(kokoro.has_english());
        for (lang, text) in [
            (Language::En, "Hello, GitHub opened version 2.5."),
            (Language::Zh, "你好，今天是星期五。"),
        ] {
            let speech = kokoro.say(text, lang, Manner::default()).expect("say");
            assert_eq!(speech.rate, KOKORO_RATE);
            assert!(speech.sound.len() > 2400);
            assert!(speech.sound.iter().any(|v| v.abs() > 0.01));
        }
    }
}
