//! One capture stream to a display, kept open. It delivers a frame whenever the
//! display changes and the newest is kept, so a picture is a copy of memory.

use anyhow::{anyhow, bail, Result};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCRunningApplication, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamOutput, SCStreamOutputType,
};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Blue, green, red, alpha.
const BGRA: u32 = u32::from_be_bytes(*b"BGRA");
const RATE: i32 = 60;
/// How long a change may take to reach the stream.
const SETTLE: Duration = Duration::from_millis(50);
const WAIT: Duration = Duration::from_secs(5);

struct Frame {
    pixels: CFRetained<CVPixelBuffer>,
    at: Instant,
}

// SAFETY: a delivered pixel buffer is no longer written; its counts are atomic
// and its memory is only read, under its own lock.
unsafe impl Send for Frame {}

#[derive(Default)]
struct State {
    frame: Option<Frame>,
    /// Why the stream ended, once it has.
    ended: Option<String>,
}

#[derive(Default)]
struct Latest {
    state: Mutex<State>,
    arrived: Condvar,
}

impl Latest {
    fn state(&self) -> MutexGuard<'_, State> {
        // A panic elsewhere leaves whole values.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and `Output` no Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Arc<Latest>]
    struct Output;

    // SAFETY: NSObjectProtocol has no requirements of its own.
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: the method has the protocol's signature.
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn sample(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind != SCStreamOutputType::Screen {
                return;
            }
            // A sample without a picture says that nothing changed.
            // SAFETY: a live sample buffer.
            let Some(pixels) = (unsafe { sample.image_buffer() }) else {
                return;
            };
            let at = Instant::now();
            self.ivars().state().frame = Some(Frame { pixels, at });
            self.ivars().arrived.notify_all();
        }
    }

    // SAFETY: the method has the protocol's signature.
    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _stream: &SCStream, error: &NSError) {
            self.ivars().state().ended = Some(error.localizedDescription().to_string());
            self.ivars().arrived.notify_all();
        }
    }
);

/// Red, green, blue and alpha of a part of a frame, one value to the pixel.
pub struct Picture<'a> {
    pub rgba: &'a mut [u8],
    /// Bytes from one row to the next.
    pub stride: usize,
    pub w: usize,
    pub h: usize,
}

pub struct Stream {
    stream: Retained<SCStream>,
    _output: Retained<Output>,
    latest: Arc<Latest>,
    /// Whether this process's windows are left out of it.
    pub hides: bool,
}

// SAFETY: SCStream is used from one thread at a time, and its callbacks only
// touch `Latest`, which is shared by a lock.
unsafe impl Send for Stream {}

impl Stream {
    /// Stream a display at `width` by `height` pixels, with no window of `own`
    /// in it, this process where the system lists it as an application.
    pub fn new(
        display: &SCDisplay,
        own: Option<&SCRunningApplication>,
        width: usize,
        height: usize,
    ) -> Result<Self> {
        let latest: Arc<Latest> = Arc::default();
        let output = Output::alloc().set_ivars(latest.clone());
        // SAFETY: NSObject's init.
        let output: Retained<Output> = unsafe { msg_send![super(output), init] };
        let apps: Vec<&SCRunningApplication> = own.into_iter().collect();
        // Excluding the application leaves out the windows it opens later too.
        // SAFETY: a live display and applications, and an empty exception list.
        let filter = unsafe {
            SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                SCContentFilter::alloc(),
                display,
                &NSArray::from_slice(&apps),
                &NSArray::new(),
            )
        };
        // SAFETY: a fresh configuration with in-range values.
        let config = unsafe {
            let config = SCStreamConfiguration::new();
            config.setWidth(width);
            config.setHeight(height);
            config.setShowsCursor(false);
            config.setPixelFormat(BGRA);
            config.setQueueDepth(3);
            config.setMinimumFrameInterval(CMTime::new(1, RATE));
            config
        };
        // SAFETY: live filter, configuration and delegate.
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(ProtocolObject::from_ref(&*output)),
            )
        };
        let queue = DispatchQueue::new("capture", None);
        // SAFETY: a live output and a serial queue of our own.
        unsafe {
            stream.addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Screen,
                Some(&queue),
            )
        }
        .map_err(|e| anyhow!("capture failed: {}", e.localizedDescription()))?;
        let failed = latest.clone();
        let started = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: null or a live error for the duration of the block.
            if let Some(error) = unsafe { error.as_ref() } {
                failed.state().ended = Some(error.localizedDescription().to_string());
                failed.arrived.notify_all();
            }
        });
        // SAFETY: a block of the handler's signature.
        unsafe { stream.startCaptureWithCompletionHandler(Some(&started)) };
        Ok(Self {
            stream,
            _output: output,
            latest,
            hides: own.is_some(),
        })
    }

    pub fn alive(&self) -> bool {
        self.latest.state().ended.is_none()
    }

    /// Sleeps until a frame newer than `after` arrives, at most `within`; when
    /// it arrived. The stream delivers one only when the display changed.
    pub fn newer(&self, after: Option<Instant>, within: Duration) -> Option<Instant> {
        let old = |state: &mut State| {
            state.ended.is_none() && state.frame.as_ref().is_none_or(|f| Some(f.at) <= after)
        };
        let (state, _) = self
            .latest
            .arrived
            .wait_timeout_while(self.latest.state(), within, old)
            .unwrap_or_else(PoisonError::into_inner);
        state
            .frame
            .as_ref()
            .map(|f| f.at)
            .filter(|at| Some(*at) > after)
    }

    /// Copy the part of the newest frame that starts at (`x`, `y`) pixels, `step`
    /// frame pixels to each one of the picture, averaged. A frame that may not
    /// show what was done at `since` is given a moment to be replaced.
    pub fn copy(
        &self,
        since: Option<Instant>,
        (x, y): (usize, usize),
        step: f64,
        out: Picture<'_>,
    ) -> Result<()> {
        let started = Instant::now();
        let mut state = self.latest.state();
        loop {
            if let Some(why) = &state.ended {
                bail!("capture stopped: {why}");
            }
            let stale = since.map(|at| at + Duration::from_secs(1) / RATE as u32);
            let limit = match &state.frame {
                None => WAIT,
                Some(frame) => match (stale, since) {
                    (Some(stale), Some(since)) if frame.at < stale => {
                        SETTLE.saturating_sub(started.saturating_duration_since(since))
                    }
                    _ => break,
                },
            };
            let left = limit.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            state = self
                .latest
                .arrived
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let frame = state
            .frame
            .as_ref()
            .ok_or_else(|| anyhow!("ScreenCaptureKit sent no picture"))?;
        read(&frame.pixels, (x, y), step, out)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: stopping needs no answer.
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}

fn read(pixels: &CVPixelBuffer, (x, y): (usize, usize), step: f64, out: Picture<'_>) -> Result<()> {
    let flags = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: a live buffer, unlocked below with the same flags.
    if unsafe { CVPixelBufferLockBaseAddress(pixels, flags) } != 0 {
        bail!("the picture could not be read");
    }
    let (width, height) = (
        CVPixelBufferGetWidth(pixels),
        CVPixelBufferGetHeight(pixels),
    );
    let stride = CVPixelBufferGetBytesPerRow(pixels);
    let base = CVPixelBufferGetBaseAddress(pixels);
    let result = if base.is_null() || width == 0 || height == 0 {
        Err(anyhow!("the picture is empty"))
    } else {
        // SAFETY: a locked packed buffer holds `height` rows of `stride` bytes.
        let source = unsafe { std::slice::from_raw_parts(base.cast::<u8>(), stride * height) };
        let source = super::common::Bgra {
            bytes: source,
            stride,
            w: width,
            h: height,
        };
        source.scaled((x, y), step, out.rgba, out.stride, (out.w, out.h));
        Ok(())
    };
    // SAFETY: locked above.
    unsafe { CVPixelBufferUnlockBaseAddress(pixels, flags) };
    result
}
