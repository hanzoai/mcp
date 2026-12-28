//! Words read from pixels on this machine, by the Vision framework.

use super::rules;
use super::screen::Capture;
use crate::{Rect, Word};
use anyhow::{anyhow, Result};
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_foundation::{NSArray, NSDictionary, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

/// The lines of text in that part of the screen, the main display when `None`.
pub fn read(capture: &mut Capture, rect: Option<Rect>) -> Result<Vec<Word>> {
    let (area, image) = capture.image(rect)?;
    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    // Names of controls are not sentences: a corrected one is another one.
    request.setUsesLanguageCorrection(false);
    request.setAutomaticallyDetectsLanguage(true);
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
