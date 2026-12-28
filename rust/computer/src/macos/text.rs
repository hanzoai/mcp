//! Words read from pixels on this machine, by the Vision framework.

use super::rules;
use super::screen::Capture;
use crate::{Rect, Word};
use anyhow::{anyhow, Result};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

fn request() -> Retained<VNRecognizeTextRequest> {
    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    // Names of controls are not sentences: a corrected one is another one.
    request.setUsesLanguageCorrection(false);
    request.setAutomaticallyDetectsLanguage(true);
    request
}

/// Reads a blank picture, which has the reader compiled and loaded. It takes
/// no picture of the screen.
pub fn warm() {
    // A white 32 by 32 PNG.
    const BLANK: &[u8] = b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x20\x00\x00\x00\x20\x08\x00\x00\x00\x00\x56\x11\x25\x28\x00\x00\x00\x16\x49\x44\x41\x54\x78\xda\x63\xf8\x4f\x00\x30\x8c\x2a\x18\x55\x30\xaa\x60\xa4\x2a\x00\x00\x3f\x68\xfc\x2e\xa9\x44\xd0\xc8\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82";
    let handler = VNImageRequestHandler::initWithData_options(
        VNImageRequestHandler::alloc(),
        &NSData::with_bytes(BLANK),
        &NSDictionary::<NSString, AnyObject>::new(),
    );
    let request = request();
    let requests: [&VNRequest; 1] = [&request];
    // A failure here is met again, and reported, by the first real read.
    let _ = handler.performRequests_error(&NSArray::from_slice(&requests));
}

/// The lines of text in that part of the screen, the main display when `None`.
pub fn read(capture: &mut Capture, rect: Option<Rect>) -> Result<Vec<Word>> {
    let (area, image) = capture.image(rect)?;
    let request = request();
    // SAFETY: a live image and no options.
    let handler = unsafe {
        VNImageRequestHandler::initWithCGImage_options(
            VNImageRequestHandler::alloc(),
            &image,
            &NSDictionary::<NSString, AnyObject>::new(),
        )
    };
    let requests: [&VNRequest; 1] = [&request];
    handler
        .performRequests_error(&NSArray::from_slice(&requests))
        .map_err(|e| anyhow!("text recognition failed: {}", e.localizedDescription()))?;
    let mut out = Vec::new();
    for line in request.results().iter().flat_map(|r| r.iter()) {
        let Some(best) = line.topCandidates(1).firstObject() else {
            continue;
        };
        // SAFETY: reads a property of a live observation.
        let b = unsafe { line.boundingBox() };
        out.push(Word {
            text: best.string().to_string(),
            rect: rules::placed(area, b.origin.x, b.origin.y, b.size.width, b.size.height),
        });
    }
    Ok(out)
}
