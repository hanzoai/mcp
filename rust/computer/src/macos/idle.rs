//! When the person last touched the mouse or keyboard, from a listen-only event
//! tap on its own thread that drops events carrying our tag.

use super::input::TAG;
use anyhow::{anyhow, bail, Result};
use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRetained, CFRunLoop};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Key down, flags changed, the mouse buttons, moves and drags, and scrolling.
const EVENTS: [u32; 13] = [1, 2, 3, 4, 5, 6, 7, 10, 12, 22, 25, 26, 27];

struct State {
    start: Instant,
    /// Idle time already elapsed at `start`.
    before: Duration,
    /// Milliseconds after `start` of the person's last event, plus one; zero
    /// while there has been none.
    last: AtomicU64,
    port: AtomicPtr<CFMachPort>,
}

unsafe extern "C-unwind" fn seen(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    state: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `state` is the Arc'd State the tap thread holds while the tap lives.
    let state = unsafe { &*state.cast::<State>() };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        // SAFETY: the port is stored before the run loop starts and outlives it.
        if let Some(port) = unsafe { state.port.load(Ordering::Acquire).as_ref() } {
            CGEvent::tap_enable(port, true);
        }
    } else {
        // SAFETY: the tap passes a live event.
        let tag = CGEvent::integer_value_field(
            Some(unsafe { event.as_ref() }),
            CGEventField::EventSourceUserData,
        );
        if tag != TAG {
            state.last.store(
                state.start.elapsed().as_millis() as u64 + 1,
                Ordering::Relaxed,
            );
        }
    }
    event.as_ptr()
}

/// A run loop, stopped from the owning thread.
struct Loop(CFRetained<CFRunLoop>);
// SAFETY: CFRunLoopStop may be called from any thread.
unsafe impl Send for Loop {}

pub struct Watch {
    state: Arc<State>,
    run: Loop,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    pub fn new() -> Result<Self> {
        // Any input type, from the hardware state. Nothing has been posted yet.
        let before = CGEventSource::seconds_since_last_event_type(
            CGEventSourceStateID::HIDSystemState,
            CGEventType(u32::MAX),
        );
        let state = Arc::new(State {
            start: Instant::now(),
            before: Duration::try_from_secs_f64(before).unwrap_or_default(),
            last: AtomicU64::new(0),
            port: AtomicPtr::new(ptr::null_mut()),
        });
        let (send, receive) = mpsc::channel();
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("idle".into())
            .spawn(move || {
                let mask = EVENTS.iter().fold(0u64, |m, e| m | 1 << e);
                // SAFETY: the callback has the required signature and `shared`
                // outlives the tap, which is invalidated before this closure ends.
                let port = unsafe {
                    CGEvent::tap_create(
                        CGEventTapLocation::SessionEventTap,
                        CGEventTapPlacement::TailAppendEventTap,
                        CGEventTapOptions::ListenOnly,
                        mask,
                        Some(seen),
                        Arc::as_ptr(&shared).cast_mut().cast::<c_void>(),
                    )
                };
                let Some(port) = port else { return };
                let source = CFMachPort::new_run_loop_source(None, Some(&port), 0);
                let (Some(source), Some(run)) = (source, CFRunLoop::current()) else {
                    port.invalidate();
                    return;
                };
                shared
                    .port
                    .store(CFRetained::as_ptr(&port).as_ptr(), Ordering::Release);
                // SAFETY: an immutable constant CoreFoundation provides.
                run.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
                if send.send(Loop(run.clone())).is_ok() {
                    CFRunLoop::run();
                }
                shared.port.store(ptr::null_mut(), Ordering::Release);
                port.invalidate();
            })?;
        match receive.recv_timeout(Duration::from_secs(2)) {
            Ok(run) => Ok(Self {
                state,
                run,
                thread: Some(thread),
            }),
            Err(_) => {
                bail!("Input Monitoring permission is missing: System Settings > Privacy & Security > Input Monitoring")
            }
        }
    }

    pub fn idle(&self) -> Result<Duration> {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err(anyhow!("the input watch stopped"));
        }
        let now = self.state.start.elapsed();
        Ok(match self.state.last.load(Ordering::Relaxed) {
            0 => now + self.state.before,
            last => now.saturating_sub(Duration::from_millis(last - 1)),
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        // A stop that lands before the loop starts running is lost, so repeat it.
        while !thread.is_finished() {
            self.run.0.stop();
            std::thread::sleep(Duration::from_millis(1));
        }
        // The thread has ended; a panic in it has nothing left to clean up.
        let _ = thread.join();
    }
}
