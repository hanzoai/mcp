//! Words in pixels, on this machine: PaddleOCR's mobile text detector and
//! English recogniser run by RTen, which is pure Rust.
//!
//! Licences: RTen is MIT or Apache-2.0; both models are Apache-2.0. They are
//! read from `~/.hanzo/models/ocr` and never fetched here:
//! - `det.onnx`, 4,826,518 bytes: huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx `inference.onnx`
//! - `rec.onnx`, 7,848,423 bytes: huggingface.co/PaddlePaddle/en_PP-OCRv5_mobile_rec_onnx `inference.onnx`
//! - `rec.yml`, 3,964 bytes: the same repository's `inference.yml`, which lists the characters

use crate::{Rect, Shot, Word};
use anyhow::{anyhow, bail, Context, Result};
use rten::Model;
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, Tensor};
use std::path::PathBuf;

/// The detector's longest side. Larger pictures are scaled down to it.
const SIDE: usize = 1600;
const HEIGHT: usize = 48;
const WIDTH: usize = 3200;
/// DB post-processing, as the model's own configuration sets it.
const INK: f32 = 0.3;
const SURE: f32 = 0.6;
const GROW: f32 = 1.5;
/// Around a change, the room its line of text may take.
const MARGIN: i32 = 24;

pub(super) struct Reader {
    det: Model,
    rec: Model,
    chars: Vec<String>,
    /// The last picture of an area and what was read in it.
    last: Option<(Rect, Shot, Vec<Word>)>,
}

impl Reader {
    pub fn open() -> Result<Self> {
        let home = std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?;
        let dir = PathBuf::from(home).join(".hanzo/models/ocr");
        let missing = || {
            format!(
                "reading pixels needs det.onnx (4.8 MB), rec.onnx (7.8 MB) and rec.yml in {}; \
                 they are inference.onnx of PaddlePaddle/PP-OCRv5_mobile_det_onnx and \
                 en_PP-OCRv5_mobile_rec_onnx on huggingface.co (Apache-2.0)",
                dir.display()
            )
        };
        let model = |name: &str| Model::load_file(dir.join(name)).with_context(missing);
        let listed = std::fs::read_to_string(dir.join("rec.yml")).with_context(missing)?;
        let chars = characters(&listed);
        if chars.is_empty() {
            bail!("rec.yml lists no characters");
        }
        Ok(Self { det: model("det.onnx")?, rec: model("rec.onnx")?, chars, last: None })
    }

    /// Words in reading order, placed relative to the picture of `area`.
    /// Of an area read before, only what has changed since is read again.
    pub fn read(&mut self, area: Rect, shot: Shot) -> Result<Vec<Word>> {
        let before = self.last.take().filter(|(a, old, _)| *a == area && (old.w, old.h) == (shot.w, shot.h));
        let words = match before {
            Some((_, old, words)) => match changed(&old, &shot) {
                None => words,
                Some(dirty) => self.update(&shot, dirty, words)?,
            },
            None => self.all(&shot)?,
        };
        self.last = Some((area, shot, words.clone()));
        Ok(words)
    }

    /// `words` with those where the picture changed read anew.
    fn update(&self, shot: &Shot, dirty: Rect, mut words: Vec<Word>) -> Result<Vec<Word>> {
        let (w, h) = (shot.w as i32, shot.h as i32);
        let part = around(dirty, &words, Rect { x: 0, y: 0, w, h });
        if part.w * part.h > w * h / 2 {
            return self.all(shot);
        }
        words.retain(|word| !meet(word.rect, part));
        for mut word in self.all(&crop(shot, part))? {
            word.rect.x += part.x;
            word.rect.y += part.y;
            words.push(word);
        }
        words.sort_by_key(|word| (word.rect.y + word.rect.h / 2, word.rect.x));
        Ok(words)
    }

    fn all(&self, shot: &Shot) -> Result<Vec<Word>> {
        let mut lines = self.lines(shot)?;
        lines.sort_by_key(|r| (r.y + r.h / 2, r.x));
        let mut words = Vec::new();
        for line in lines {
            words.extend(self.line(shot, line)?);
        }
        Ok(words)
    }

    /// Where lines of text are.
    fn lines(&self, shot: &Shot) -> Result<Vec<Rect>> {
        let (w, h) = (shot.w as usize, shot.h as usize);
        let scale = (SIDE as f32 / w.max(h) as f32).min(1.0);
        let fit = |v: usize| (((v as f32 * scale) / 32.0).round() as usize).max(1) * 32;
        let (tw, th) = (fit(w), fit(h));
        let whole = Rect { x: 0, y: 0, w: w as i32, h: h as i32 };
        // Channels in blue, green, red order, as the model was trained.
        let input = planes(shot, whole, tw, th, [0.485, 0.456, 0.406], [0.229, 0.224, 0.225]);
        let output = self.det.run_one(input.view().into(), None)?;
        let output: Tensor<f32> = output.try_into().map_err(|_| anyhow!("the detector's answer is not numbers"))?;
        let ink: Vec<f32> = output.iter().copied().collect();
        if ink.len() != tw * th {
            bail!("the detector answered for a picture of another size");
        }
        let (sx, sy) = (w as f32 / tw as f32, h as f32 / th as f32);
        let mut seen = vec![false; ink.len()];
        let mut lines = Vec::new();
        for start in 0..ink.len() {
            if seen[start] || ink[start] <= INK {
                continue;
            }
            seen[start] = true;
            let (mut stack, mut n, mut sum) = (vec![start], 0usize, 0f32);
            let (mut x0, mut y0, mut x1, mut y1) = (tw, th, 0, 0);
            while let Some(at) = stack.pop() {
                let (x, y) = (at % tw, at / tw);
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                n += 1;
                sum += ink[at];
                let near = [(x > 0).then(|| at - 1), (x + 1 < tw).then(|| at + 1), at.checked_sub(tw), Some(at + tw)];
                for next in near.into_iter().flatten() {
                    if next < ink.len() && !seen[next] && ink[next] > INK {
                        seen[next] = true;
                        stack.push(next);
                    }
                }
            }
            let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
            if bw < 3.0 || bh < 3.0 || sum / (n as f32) < SURE {
                continue;
            }
            // The model marks the core of each line; this is the rest of it.
            let grow = bw * bh * GROW / (2.0 * (bw + bh));
            let left = (((x0 as f32 - grow) * sx).floor() as i32).max(0);
            let top = (((y0 as f32 - grow) * sy).floor() as i32).max(0);
            let right = (((x1 as f32 + 1.0 + grow) * sx).ceil() as i32).min(w as i32);
            let bottom = (((y1 as f32 + 1.0 + grow) * sy).ceil() as i32).min(h as i32);
            lines.push(Rect { x: left, y: top, w: right - left, h: bottom - top });
        }
        Ok(lines)
    }

    /// The words of one line, each placed where its letters were seen.
    fn line(&self, shot: &Shot, line: Rect) -> Result<Vec<Word>> {
        if line.w <= 0 || line.h <= 0 {
            return Ok(Vec::new());
        }
        let wide = (HEIGHT * line.w as usize).div_ceil(line.h as usize).clamp(16, WIDTH);
        let tw = wide.div_ceil(8) * 8;
        let mut input = planes(shot, line, wide, HEIGHT, [0.5; 3], [0.5; 3]);
        if tw != wide {
            let mut padded = NdTensor::<f32, 4>::zeros([1, 3, HEIGHT, tw]);
            for c in 0..3 {
                for y in 0..HEIGHT {
                    for x in 0..wide {
                        padded[[0, c, y, x]] = input[[0, c, y, x]];
                    }
                }
            }
            input = padded;
        }
        let output = self.rec.run_one(input.view().into(), None)?;
        let output: Tensor<f32> = output.try_into().map_err(|_| anyhow!("the recogniser's answer is not numbers"))?;
        let [_, steps, classes] = output.shape().try_into().map_err(|_| anyhow!("unexpected answer shape"))?;
        let odds: Vec<f32> = output.iter().copied().collect();
        // Class 0 is "nothing", then the listed characters, then the space.
        let mut letters: Vec<(usize, &str)> = Vec::new();
        let mut last = 0;
        for (t, row) in odds.chunks_exact(classes.max(1)).enumerate().take(steps) {
            let best = row.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |b| b.0);
            if best != 0 && best != last {
                letters.push((t, self.chars.get(best - 1).map_or(" ", String::as_str)));
            }
            last = best;
        }
        // One step of the answer covers this many pixels of the screen.
        let step = line.w as f32 * tw as f32 / wide as f32 / steps.max(1) as f32;
        let mut words = Vec::new();
        for part in letters.split(|(_, c)| *c == " ") {
            let (Some(first), Some(end)) = (part.first(), part.last()) else { continue };
            let left = line.x + (first.0 as f32 * step) as i32;
            let right = (line.x + ((end.0 + 1) as f32 * step).ceil() as i32).min(line.x + line.w);
            words.push(Word {
                text: part.iter().map(|(_, c)| *c).collect(),
                rect: Rect { x: left, y: line.y, w: (right - left).max(1), h: line.h },
            });
        }
        Ok(words)
    }
}

/// The smallest rectangle holding every pixel that differs, both of one size.
fn changed(old: &Shot, new: &Shot) -> Option<Rect> {
    let stride = (new.w as usize * 4).max(4);
    let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
    for (y, (a, b)) in old.rgba.chunks_exact(stride).zip(new.rgba.chunks_exact(stride)).enumerate() {
        if a == b {
            continue;
        }
        let differ = |(a, b): (&[u8], &[u8])| a != b;
        let pixels = || a.chunks_exact(4).zip(b.chunks_exact(4));
        let first = pixels().position(differ).unwrap_or(0);
        let last = pixels().rposition(differ).unwrap_or(0);
        (left, top) = (left.min(first), top.min(y));
        (right, bottom) = (right.max(last + 1), y + 1);
    }
    (bottom > 0).then(|| Rect {
        x: left as i32,
        y: top as i32,
        w: (right - left) as i32,
        h: (bottom - top) as i32,
    })
}

fn meet(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// The part to read again for a change: room around it, and the whole of every
/// word it then touches, so that no word is cut.
fn around(dirty: Rect, words: &[Word], within: Rect) -> Rect {
    let span = |a: Rect, b: Rect| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect { x, y, w: (a.x + a.w).max(b.x + b.w) - x, h: (a.y + a.h).max(b.y + b.h) - y }
    };
    let clip = |r: Rect| {
        let (x, y) = (r.x.max(within.x), r.y.max(within.y));
        let (right, bottom) = ((r.x + r.w).min(within.x + within.w), (r.y + r.h).min(within.y + within.h));
        Rect { x, y, w: right - x, h: bottom - y }
    };
    let mut part =
        clip(Rect { x: dirty.x - MARGIN, y: dirty.y - MARGIN, w: dirty.w + 2 * MARGIN, h: dirty.h + 2 * MARGIN });
    loop {
        let grown = words.iter().filter(|w| meet(w.rect, part)).fold(part, |all, w| clip(span(all, w.rect)));
        if grown == part {
            return part;
        }
        part = grown;
    }
}

/// `part` of a picture, which lies inside it.
fn crop(shot: &Shot, part: Rect) -> Shot {
    let stride = shot.w as usize * 4;
    let (from, wide) = (part.x as usize * 4, part.w as usize * 4);
    let rgba = (part.y..part.y + part.h)
        .flat_map(|y| shot.rgba[y as usize * stride + from..][..wide].iter().copied())
        .collect();
    Shot { w: part.w as u32, h: part.h as u32, rgba }
}

/// Part of a picture resized to `tw` by `th`, one plane per colour.
fn planes(shot: &Shot, part: Rect, tw: usize, th: usize, mean: [f32; 3], spread: [f32; 3]) -> NdTensor<f32, 4> {
    let mut out = NdTensor::<f32, 4>::zeros([1, 3, th, tw]);
    let stride = shot.w as usize * 4;
    let (sx, sy) = (part.w as f32 / tw as f32, part.h as f32 / th as f32);
    let at = |v: usize, s: f32, from: i32, size: i32| {
        let p = ((v as f32 + 0.5) * s - 0.5).clamp(0.0, (size - 1) as f32);
        let low = p as usize;
        (from as usize + low, from as usize + (low + 1).min(size as usize - 1), p - low as f32)
    };
    for y in 0..th {
        let (y0, y1, fy) = at(y, sy, part.y, part.h);
        for x in 0..tw {
            let (x0, x1, fx) = at(x, sx, part.x, part.w);
            for (plane, c) in [2usize, 1, 0].into_iter().enumerate() {
                let p = |x: usize, y: usize| f32::from(shot.rgba[y * stride + x * 4 + c]);
                let top = p(x0, y0) + (p(x1, y0) - p(x0, y0)) * fx;
                let bottom = p(x0, y1) + (p(x1, y1) - p(x0, y1)) * fx;
                out[[0, plane, y, x]] = ((top + (bottom - top) * fy) / 255.0 - mean[plane]) / spread[plane];
            }
        }
    }
    out
}

/// The `character_dict` list of a PaddleOCR configuration.
fn characters(yml: &str) -> Vec<String> {
    yml.lines()
        .skip_while(|l| l.trim() != "character_dict:")
        .skip(1)
        .map_while(|l| l.trim_start().strip_prefix("- "))
        .map(|c| match c.strip_prefix('\'').and_then(|c| c.strip_suffix('\'')) {
            Some(quoted) => quoted.replace("''", "'"),
            None => c.trim_matches('"').to_owned(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{around, changed, crop};
    use crate::{Rect, Shot, Word};

    #[test]
    fn only_what_changed_is_read_again() {
        let blank = Shot { w: 200, h: 100, rgba: vec![0; 200 * 100 * 4] };
        assert_eq!(changed(&blank, &blank), None);
        let mut drawn = blank.clone();
        for (x, y) in [(150, 60), (160, 70)] {
            drawn.rgba[(y * 200 + x) * 4] = 255;
        }
        let dirty = Rect { x: 150, y: 60, w: 11, h: 11 };
        assert_eq!(changed(&blank, &drawn), Some(dirty));
        // A word the change comes near is read whole; one far off is left.
        let word = |x, y| Word { text: "a".into(), rect: Rect { x, y, w: 60, h: 10 } };
        let within = Rect { x: 0, y: 0, w: 200, h: 100 };
        let part = around(dirty, &[word(80, 60), word(0, 0)], within);
        assert_eq!(part, Rect { x: 80, y: 36, w: 105, h: 59 });
        assert_eq!(crop(&drawn, dirty).rgba.len(), 11 * 11 * 4);
    }

    #[test]
    fn a_dictionary_is_a_list_of_characters() {
        let yml =
            "PostProcess:\n  name: CTCLabelDecode\n  character_dict:\n  - '0'\n  - A\n  - ''''\n  - \"é\"\nx: 1\n";
        assert_eq!(super::characters(yml), ["0", "A", "'", "é"]);
    }
}
