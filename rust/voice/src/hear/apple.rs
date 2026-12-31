//! Apple on-device Speech recognition (`SFSpeechRecognizer` + `SpeechAnalyzer`
//! probe on macOS 26/27+).
//!
//! Always checks `SFSpeechRecognizer::authorizationStatus()` (`== 3`) fast-path
//! first to avoid blocking headless tests/daemons on interactive TCC prompts.

use std::{
    sync::mpsc,
    time::Duration,
};

use anyhow::{bail, Context, Result};
use block2::RcBlock;
use objc2::{
    msg_send,
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_foundation::{NSData, NSLocale, NSString};

use crate::{Language, RATE};

use super::edge_pad;

#[link(name = "Speech", kind = "framework")]
extern "C" {}

#[repr(isize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthStatus {
    NotDetermined = 0,
    Denied = 1,
    Restricted = 2,
    Authorized = 3,
}

impl AuthStatus {
    fn from_raw(v: isize) -> Self {
        match v {
            1 => AuthStatus::Denied,
            2 => AuthStatus::Restricted,
            3 => AuthStatus::Authorized,
            _ => AuthStatus::NotDetermined,
        }
    }
}

pub struct AppleSpeech {
    language: Language,
    has_speech_analyzer: bool,
}

impl AppleSpeech {
    /// Checks TCC `authorizationStatus` fast-path (`== 3`) immediately without
    /// invoking a blocking `requestAuthorization` dialog in headless sessions.
    pub fn new(language: Language) -> Result<Self> {
        let status = Self::authorization_status();
        match status {
            AuthStatus::Authorized => {}
            AuthStatus::Denied => bail!("Apple Speech recognition permission denied (TCC status 1)"),
            AuthStatus::Restricted => {
                bail!("Apple Speech recognition restricted on this device (TCC status 2)")
            }
            AuthStatus::NotDetermined => bail!(
                "Apple Speech recognition not yet authorized (TCC status 0); pre-authorize to avoid headless prompt block"
            ),
        }
        let has_speech_analyzer = AnyClass::get(c"SpeechAnalyzer").is_some()
            || AnyClass::get(c"SFSpeechAnalyzer").is_some();
        Ok(AppleSpeech {
            language,
            has_speech_analyzer,
        })
    }

    pub fn authorization_status() -> AuthStatus {
        let Some(cls) = AnyClass::get(c"SFSpeechRecognizer") else {
            return AuthStatus::Restricted;
        };
        let raw: isize = unsafe { msg_send![cls, authorizationStatus] };
        AuthStatus::from_raw(raw)
    }

    pub fn uses_speech_analyzer_api(&self) -> bool {
        self.has_speech_analyzer
    }

    pub fn hear(&self, sound: &[f32]) -> Result<String> {
        if sound.len() < 1600 {
            return Ok(String::new());
        }
        if Self::authorization_status() != AuthStatus::Authorized {
            bail!("Apple Speech authorization revoked");
        }
        let padded = edge_pad(sound);
        unsafe {
            let recognizer_cls =
                AnyClass::get(c"SFSpeechRecognizer").context("SFSpeechRecognizer unavailable")?;
            let locale_id = NSString::from_str(match self.language {
                Language::En => "en-US",
                Language::Zh => "zh-CN",
                Language::Fr => "fr-FR",
                Language::Ko => "ko-KR",
                Language::Pl => "pl-PL",
                Language::Es => "es-ES",
            });
            let locale: *mut AnyObject =
                msg_send![AnyClass::get(c"NSLocale").unwrap(), localeWithLocaleIdentifier: &*locale_id];
            let alloc: *mut AnyObject = msg_send![recognizer_cls, alloc];
            let recognizer: *mut AnyObject = msg_send![alloc, initWithLocale: locale];
            if recognizer.is_null() {
                bail!("SFSpeechRecognizer initWithLocale failed");
            }
            let available: Bool = msg_send![recognizer, isAvailable];
            if !available.as_bool() {
                bail!("Apple Speech recognizer is unavailable");
            }

            let req_cls = AnyClass::get(c"SFSpeechAudioBufferRecognitionRequest")
                .context("SFSpeechAudioBufferRecognitionRequest unavailable")?;
            let req_alloc: *mut AnyObject = msg_send![req_cls, alloc];
            let request: *mut AnyObject = msg_send![req_alloc, init];
            let supports_local: Bool = msg_send![recognizer, supportsOnDeviceRecognition];
            if supports_local.as_bool() {
                let _: () = msg_send![request, setRequiresOnDeviceRecognition: Bool::YES];
            }
            let _: () = msg_send![request, setShouldReportPartialResults: Bool::NO];

            let fmt_cls = AnyClass::get(c"AVAudioFormat").context("AVAudioFormat unavailable")?;
            let fmt_alloc: *mut AnyObject = msg_send![fmt_cls, alloc];
            let format: *mut AnyObject = msg_send![
                fmt_alloc,
                initStandardFormatWithSampleRate: f64::from(RATE),
                channels: 1u32
            ];
            let buf_cls =
                AnyClass::get(c"AVAudioPCMBuffer").context("AVAudioPCMBuffer unavailable")?;
            let buf_alloc: *mut AnyObject = msg_send![buf_cls, alloc];
            let buffer: *mut AnyObject = msg_send![
                buf_alloc,
                initWithPCMFormat: format,
                frameCapacity: padded.len() as u32
            ];
            let _: () = msg_send![buffer, setFrameLength: padded.len() as u32];
            let ch_data: *const *mut f32 = msg_send![buffer, floatChannelData];
            if !ch_data.is_null() && !(*ch_data).is_null() {
                std::ptr::copy_nonoverlapping(padded.as_ptr(), *ch_data, padded.len());
            }

            let _: () = msg_send![request, appendAudioPCMBuffer: buffer];
            let _: () = msg_send![request, endAudio];

            let (tx, rx) = mpsc::channel::<std::result::Result<String, String>>();
            let handler = RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
                if !error.is_null() {
                    let desc: *const AnyObject = msg_send![error, localizedDescription];
                    let msg = if desc.is_null() {
                        "Apple Speech recognition error".to_string()
                    } else {
                        let ptr: *const std::os::raw::c_char = msg_send![desc, UTF8String];
                        std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
                    };
                    let _ = tx.send(Err(msg));
                    return;
                }
                if !result.is_null() {
                    let is_final: Bool = msg_send![result, isFinal];
                    if is_final.as_bool() {
                        let best: *mut AnyObject = msg_send![result, bestTranscription];
                        let formatted: *mut AnyObject = msg_send![best, formattedString];
                        let ptr: *const std::os::raw::c_char = msg_send![formatted, UTF8String];
                        let text = if ptr.is_null() {
                            String::new()
                        } else {
                            std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
                        };
                        let _ = tx.send(Ok(text));
                    }
                }
            });
            let _task: *mut AnyObject = msg_send![
                recognizer,
                recognitionTaskWithRequest: request,
                resultHandler: &*handler
            ];
            let _keep_locale = core::mem::ManuallyDrop::new(NSData::new());
            let _ = NSLocale::currentLocale();
            let got = rx
                .recv_timeout(Duration::from_secs(15))
                .context("Apple Speech recognition timed out")?;
            got.map_err(|e| anyhow::anyhow!("{e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_status_fast_path_never_blocks_headless() {
        let status = AppleSpeech::authorization_status();
        // Calling new() in un-authorized/headless environments returns immediately
        // without blocking on requestAuthorization().
        let res = AppleSpeech::new(Language::En);
        if status == AuthStatus::Authorized {
            assert!(res.is_ok());
        } else {
            assert!(res.is_err());
        }
    }
}
