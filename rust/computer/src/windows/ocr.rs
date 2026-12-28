//! Words read from pixels on this machine, by Windows.Media.Ocr.

use super::{rules, screen};
use crate::{Rect, Word};
use ::windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use ::windows::Media::Ocr::OcrEngine;
use ::windows::Storage::Streams::DataWriter;
use anyhow::{Context, Result};

/// The lines of text in that part of the screen, the primary monitor when `None`.
pub fn read(rect: Option<Rect>) -> Result<Vec<Word>> {
    let (w, h) = screen::size();
    let area = rect.unwrap_or(Rect { x: 0, y: 0, w, h });
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .context("Windows has no text recognition for your languages: add one under Settings > Time & language > Language")?;
    let shot = screen::shot(Some(area))?;
    let (width, height) = (shot.w as usize, shot.h as usize);
    // A larger picture than the engine takes is reduced first.
    let limit = OcrEngine::MaxImageDimension()?.max(1) as usize;
    let by = width.max(height).div_ceil(limit).max(1);
    let (pixels, width, height) = match by {
        1 => (shot.rgba, width, height),
        _ => rules::shrink(&shot.rgba, width, height, by),
    };
    let writer = DataWriter::new()?;
    writer.WriteBytes(&pixels)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Rgba8,
        width as i32,
        height as i32,
    )?;
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    let mut out = Vec::new();
    for line in result.Lines()? {
        // A line has no box of its own; its words do.
        let mut around: Option<(f32, f32, f32, f32)> = None;
        for word in line.Words()? {
            let r = word.BoundingRect()?;
            let (left, top, right, bottom) = (r.X, r.Y, r.X + r.Width, r.Y + r.Height);
            around = Some(around.map_or((left, top, right, bottom), |a| {
                (a.0.min(left), a.1.min(top), a.2.max(right), a.3.max(bottom))
            }));
        }
        let Some((left, top, right, bottom)) = around else {
            continue;
        };
        let back = |v: f32| (v * by as f32).round() as i32;
        out.push(Word {
            text: line.Text()?.to_string(),
            rect: Rect {
                x: area.x + back(left),
                y: area.y + back(top),
                w: back(right - left),
                h: back(bottom - top),
            },
        });
    }
    Ok(out)
}
