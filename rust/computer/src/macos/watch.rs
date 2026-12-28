//! What happens on the desktop while nothing is asked: the person's own input,
//! from a listen-only event tap, and each application's accessibility
//! notifications. One thread runs the loop both report on.

use super::ax::Ax;
use super::common::{Changes, Rest, Subscriptions};
use super::input::TAG;
use anyhow::{anyhow, bail, Result};
use objc2_application_services::{AXError, AXObserver, AXUIElement};
use objc2_core_foundation::{
    kCFRunLoopCommonModes, CFMachPort, CFRetained, CFRunLoop, CFRunLoopTimer, CFString,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
    CGPreflightListenEventAccess,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Key down, flags changed, the mouse buttons, moves and drags, and scrolling.
const EVENTS: [u32; 13] = [1, 2, 3, 4, 5, 6, 7, 10, 12, 22, 25, 26, 27];

/// Asked of the application element, they cover everything inside it.
const NOTIFICATIONS: [&str; 22] = [
    "AXFocusedUIElementChanged",
    "AXFocusedWindowChanged",
    "AXMainWindowChanged",
    "AXWindowCreated",
    "AXWindowMoved",
    "AXWindowResized",
    "AXWindowMiniaturized",
    "AXWindowDeminiaturized",
    "AXApplicationActivated",
    "AXApplicationDeactivated",
    "AXApplicationHidden",
    "AXApplicationShown",
    "AXCreated",
    "AXUIElementDestroyed",
    "AXValueChanged",
    "AXTitleChanged",
    "AXLayoutChanged",
    "AXLoadComplete",
    "AXRowCountChanged",
    "AXSelectedChildrenChanged",
    "AXSelectedTextChanged",
    "AXMenuItemSelected",
];

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    pub fn IsSecureEventInputEnabled() -> u8;
}

struct Tap {
    start: Instant,
    /// Idle time already elapsed at `start`.
    before: Duration,
    /// Milliseconds after `start` of the person's last event, plus one; zero
    /// while there has been none.
    last: AtomicU64,
    /// Null when there is no tap.
    port: AtomicPtr<CFMachPort>,
    rest: Rest,
    changes: Arc<Changes>,
}

unsafe extern "C-unwind" fn seen(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    tap: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `tap` is the Arc'd Tap the watch thread holds while the tap lives.
    let tap = unsafe { &*tap.cast::<Tap>() };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        // SAFETY: the port is stored before the run loop starts and outlives it.
        if let Some(port) = unsafe { tap.port.load(Ordering::Acquire).as_ref() } {
            CGEvent::tap_enable(port, true);
        }
    } else {
        // SAFETY: the tap passes a live event.
        let live = unsafe { event.as_ref() };
        let tag = CGEvent::integer_value_field(Some(live), CGEventField::EventSourceUserData);
        let at = CGEvent::location(Some(live));
        let (x, y) = (at.x.round() as i32, at.y.round() as i32);
        let drifting = matches!(kind, CGEventType::MouseMoved | CGEventType::ScrollWheel);
        if tag == TAG {
            tap.rest.set(x, y);
        } else if !drifting || tap.rest.left(x, y) {
            tap.last.store(
                tap.start.elapsed().as_millis() as u64 + 1,
                Ordering::Relaxed,
            );
            tap.changes.person();
        }
    }
    event.as_ptr()
}

/// What one observer's notifications are counted against.
struct Context {
    pid: u32,
    changes: Arc<Changes>,
}

unsafe extern "C-unwind" fn notified(
    _observer: NonNull<AXObserver>,
    _element: NonNull<AXUIElement>,
    _name: NonNull<CFString>,
    context: *mut c_void,
) {
    // SAFETY: `context` is a boxed Context the Watch keeps until its thread ends.
    let context = unsafe { &*context.cast::<Context>() };
    context.changes.changed(context.pid);
}

extern "C-unwind" fn never(_timer: *mut CFRunLoopTimer, _info: *mut c_void) {}

/// The thread's run loop. Adding sources, waking and stopping work from any
/// thread.
struct Loop(CFRetained<CFRunLoop>);
// SAFETY: the CFRunLoop functions used on it are thread safe.
unsafe impl Send for Loop {}

/// The observers, shared with the thread that makes them.
#[derive(Default)]
struct Observers {
    asked: Subscriptions<u32>,
    live: HashMap<u32, CFRetained<AXObserver>>,
    /// Boxed so their addresses hold; kept for as long as any observer.
    contexts: HashMap<u32, Box<Context>>,
    /// The watch is gone: nothing more is asked or listened to.
    closed: bool,
}

// SAFETY: the observers are only created, attached to the run loop and released,
// all of which CoreFoundation allows from any thread, one at a time under the
// lock.
unsafe impl Send for Observers {}

fn lock(observers: &Mutex<Observers>) -> MutexGuard<'_, Observers> {
    // A panic elsewhere leaves maps that are still whole.
    observers.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Watch {
    tap: Arc<Tap>,
    run: Loop,
    thread: Option<JoinHandle<()>>,
    observers: Arc<Mutex<Observers>>,
    /// Applications to subscribe to. Closing it ends the subscriber.
    ask: Option<mpsc::Sender<u32>>,
}

/// Ask one application for its notifications. `None` when it would not take a
/// single one, or did not answer.
fn observer(pid: u32, context: *mut c_void) -> Option<CFRetained<AXObserver>> {
    let mut out: *mut AXObserver = ptr::null_mut();
    // SAFETY: `out` is a valid slot for a +1 observer and the callback has the
    // required signature.
    let error =
        unsafe { AXObserver::create(pid as libc::pid_t, Some(notified), NonNull::from(&mut out)) };
    let out = NonNull::new(out).filter(|_| error == AXError::Success)?;
    // SAFETY: a +1 reference written by the create function.
    let observer = unsafe { CFRetained::from_raw(out) };
    let app = Ax::app(pid);
    let mut taken = false;
    for name in NOTIFICATIONS {
        let name = CFString::from_static_str(name);
        // SAFETY: live observer and element; `context` outlives both.
        match unsafe { observer.add_notification(app.raw(), &name, context) } {
            AXError::Success => taken = true,
            // Waiting for the rest would take as long each.
            AXError::CannotComplete => return None,
            _ => {}
        }
    }
    taken.then_some(observer)
}

fn subscribe(
    ask: mpsc::Receiver<u32>,
    observers: Arc<Mutex<Observers>>,
    changes: Arc<Changes>,
    run: Loop,
) {
    for pid in ask {
        let context = {
            let mut held = lock(&observers);
            if held.closed {
                return;
            }
            let changes = changes.clone();
            let context = held
                .contexts
                .entry(pid)
                .or_insert_with(|| Box::new(Context { pid, changes }));
            ptr::from_ref::<Context>(context)
                .cast_mut()
                .cast::<c_void>()
        };
        // Not under the lock: the application takes its own time to answer.
        let made = observer(pid, context);
        let mut held = lock(&observers);
        held.asked.answered(pid, made.is_some());
        let Some(made) = made.filter(|_| held.asked.heard(pid) && !held.closed) else {
            continue;
        };
        // SAFETY: a live observer and an immutable constant.
        unsafe {
            run.0
                .add_source(Some(&made.run_loop_source()), kCFRunLoopCommonModes);
        }
        run.0.wake_up();
        held.live.insert(pid, made);
        // What changed before it was listening was not reported.
        changes.changed(pid);
    }
}

fn listen(tap: &Arc<Tap>, run: &CFRunLoop) -> Option<CFRetained<CFMachPort>> {
    let mask = EVENTS.iter().fold(0u64, |m, e| m | 1 << e);
    // SAFETY: the callback has the required signature and `tap` outlives the
    // port, which is invalidated before the thread releases it.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            mask,
            Some(seen),
            Arc::as_ptr(tap).cast_mut().cast::<c_void>(),
        )
    }?;
    let Some(source) = CFMachPort::new_run_loop_source(None, Some(&port), 0) else {
        port.invalidate();
        return None;
    };
    tap.port
        .store(CFRetained::as_ptr(&port).as_ptr(), Ordering::Release);
    // SAFETY: an immutable constant CoreFoundation provides.
    run.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    Some(port)
}

impl Watch {
    pub fn new(changes: Arc<Changes>) -> Result<Self> {
        // Any input type, from the hardware state.
        let before = CGEventSource::seconds_since_last_event_type(
            CGEventSourceStateID::HIDSystemState,
            CGEventType(u32::MAX),
        );
        let tap = Arc::new(Tap {
            start: Instant::now(),
            before: Duration::try_from_secs_f64(before).unwrap_or_default(),
            last: AtomicU64::new(0),
            port: AtomicPtr::new(ptr::null_mut()),
            rest: Rest::default(),
            changes,
        });
        if let Some(now) = CGEvent::new(None) {
            let at = CGEvent::location(Some(&now));
            tap.rest.set(at.x.round() as i32, at.y.round() as i32);
        }
        let (send, receive) = mpsc::channel();
        let shared = tap.clone();
        let thread = std::thread::Builder::new()
            .name("watch".into())
            .spawn(move || {
                let Some(run) = CFRunLoop::current() else {
                    return;
                };
                // A run loop with nothing on it returns at once; this timer
                // is due in a few thousand years.
                // SAFETY: the callback has the timer signature and takes no context.
                let timer = unsafe {
                    CFRunLoopTimer::new(None, 1e11, 0.0, 0, 0, Some(never), ptr::null_mut())
                };
                let Some(timer) = timer else { return };
                // SAFETY: an immutable constant CoreFoundation provides.
                run.add_timer(Some(&timer), unsafe { kCFRunLoopCommonModes });
                let port = listen(&shared, &run);
                if send.send(Loop(run.clone())).is_ok() {
                    CFRunLoop::run();
                }
                shared.port.store(ptr::null_mut(), Ordering::Release);
                if let Some(port) = port {
                    port.invalidate();
                }
            })?;
        let run = receive
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| anyhow!("could not start watching the desktop"))?;
        let observers = Arc::new(Mutex::new(Observers::default()));
        let (ask, asked) = mpsc::channel();
        let shared = observers.clone();
        let (changes, on) = (tap.changes.clone(), Loop(run.0.clone()));
        // Never joined: it may be waiting on an application that hangs, and it
        // holds everything it uses.
        std::thread::Builder::new()
            .name("subscribe".into())
            .spawn(move || subscribe(asked, shared, changes, on))?;
        Ok(Self {
            tap,
            run,
            thread: Some(thread),
            observers,
            ask: Some(ask),
        })
    }

    /// Listen to this application from now on. Returns at once.
    pub fn observe(&self, pid: u32) {
        if lock(&self.observers).asked.want(pid) {
            // The subscriber only ends when this sender is dropped.
            if let Some(ask) = &self.ask {
                let _ = ask.send(pid);
            }
        }
    }

    /// The application now in front: one that refused is asked again.
    pub fn front(&self, pid: u32) {
        lock(&self.observers).asked.front(pid);
    }

    /// Stop listening to applications that have quit.
    pub fn prune(&self) {
        let mut held = lock(&self.observers);
        let gone = held.asked.keep(|pid| {
            // SAFETY: signal 0 only asks whether the process is there.
            unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
        });
        for pid in gone {
            if let Some(observer) = held.live.remove(&pid) {
                // SAFETY: a live observer and an immutable constant.
                unsafe {
                    self.run
                        .0
                        .remove_source(Some(&observer.run_loop_source()), kCFRunLoopCommonModes);
                }
            }
        }
    }

    /// Whether changes in this application are being reported.
    pub fn observes(&self, pid: u32) -> bool {
        lock(&self.observers).asked.heard(pid)
    }

    /// Whether no application is listened to or about to be.
    pub fn deaf(&self) -> bool {
        lock(&self.observers).asked.none()
    }

    /// Whether the event tap could be made at all.
    pub fn tapped(&self) -> bool {
        !self.tap.port.load(Ordering::Acquire).is_null()
    }

    pub fn idle(&self) -> Result<Duration> {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            bail!("the input watch stopped");
        }
        // SAFETY: the port lives until the thread ends, which only Drop does.
        let port = unsafe { self.tap.port.load(Ordering::Acquire).as_ref() };
        let listening = CGPreflightListenEventAccess() && port.is_some_and(CGEvent::tap_is_enabled);
        if !listening {
            bail!("Input Monitoring permission is missing: System Settings > Privacy & Security > Input Monitoring");
        }
        // SAFETY: takes no arguments and only reads a global flag.
        if unsafe { IsSecureEventInputEnabled() } != 0 {
            bail!("secure keyboard entry is on: the person's typing cannot be seen");
        }
        let now = self.tap.start.elapsed();
        Ok(match self.tap.last.load(Ordering::Relaxed) {
            0 => now + self.tap.before,
            last => now.saturating_sub(Duration::from_millis(last - 1)),
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.ask = None;
        lock(&self.observers).closed = true;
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
