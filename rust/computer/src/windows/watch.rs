//! What happens on the desktop while nothing is asked: the person's own input,
//! from low-level hooks that tell injected events apart, and window changes,
//! from WinEvent hooks. One thread pumps the messages both arrive on.

use super::common::{Changes, Rest};
use super::system;
use ::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use ::windows::Win32::System::SystemInformation::{GetTickCount, GetTickCount64};
use ::windows::Win32::System::Threading::GetCurrentThreadId;
use ::windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use ::windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetAncestor, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, EVENT_CONSOLE_CARET, EVENT_CONSOLE_END_APPLICATION, EVENT_OBJECT_CREATE,
    EVENT_OBJECT_TEXTSELECTIONCHANGED, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, GA_ROOT,
    HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED,
    MSG, MSLLHOOKSTRUCT, OBJID_CURSOR, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_QUIT,
};
use anyhow::{anyhow, bail, Result};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::Duration;

/// `GetTickCount64` at the person's last event. Hooks carry no context, so it
/// is process wide.
static LAST: AtomicU64 = AtomicU64::new(0);
/// Where the pointer rests.
static REST: LazyLock<Rest> = LazyLock::new(Rest::default);
/// `GetTickCount` when a hook was last called, for any event.
static CALLED: AtomicU32 = AtomicU32::new(0);
/// Longest the system's own record of input may run ahead of the hooks.
const LAG: u32 = 2000;

thread_local! {
    /// Where this watch thread counts. Both kinds of hook run on the thread
    /// that set them.
    static CHANGES: RefCell<Option<Arc<Changes>>> = const { RefCell::new(None) };
}

fn count(with: impl FnOnce(&Changes)) {
    CHANGES.with_borrow(|changes| {
        if let Some(changes) = changes {
            with(changes);
        }
    });
}

fn input(theirs: bool) {
    // SAFETY: reads the tick counters.
    let (long, short) = unsafe { (GetTickCount64(), GetTickCount()) };
    CALLED.store(short, Ordering::Relaxed);
    if theirs {
        LAST.store(long, Ordering::Relaxed);
        count(Changes::person);
    }
}

unsafe extern "system" fn keyboard(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION `l` points to a KBDLLHOOKSTRUCT.
        let event = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        input(event.flags.0 & LLKHF_INJECTED.0 == 0);
    }
    // SAFETY: passes the arguments on unchanged.
    unsafe { CallNextHookEx(None, code, w, l) }
}

unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION `l` points to an MSLLHOOKSTRUCT.
        let event = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        let drifting = matches!(w.0 as u32, WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_MOUSEHWHEEL);
        if event.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0 {
            REST.set(event.pt.x, event.pt.y);
            input(false);
        } else {
            input(!drifting || REST.left(event.pt.x, event.pt.y));
        }
    }
    // SAFETY: passes the arguments on unchanged.
    unsafe { CallNextHookEx(None, code, w, l) }
}

unsafe extern "system" fn changed(
    _hook: HWINEVENTHOOK,
    _event: u32,
    window: HWND,
    object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    // The pointer moving is not a change to anything.
    if object == OBJID_CURSOR.0 || window.is_invalid() {
        return;
    }
    // SAFETY: any handle is accepted.
    let root = unsafe { GetAncestor(window, GA_ROOT) };
    let (pid, _) = system::owner(if root.is_invalid() { window } else { root });
    count(|changes| changes.changed(pid));
}

struct Hook(HHOOK);
impl Drop for Hook {
    fn drop(&mut self) {
        // Nothing to do if removal fails.
        // SAFETY: a hook this thread installed.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

struct Events(HWINEVENTHOOK);
impl Events {
    fn new(first: u32, last: u32) -> Option<Self> {
        // SAFETY: an out of context hook with a callback of the right type.
        let hook = unsafe {
            SetWinEventHook(
                first,
                last,
                None,
                Some(changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        (!hook.is_invalid()).then_some(Self(hook))
    }
}
impl Drop for Events {
    fn drop(&mut self) {
        // Nothing to do if removal fails.
        // SAFETY: a hook this thread installed.
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

/// The system's tick of the last input of any kind.
fn last_input() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` carries its size.
    unsafe { GetLastInputInfo(&mut info) }
        .as_bool()
        .then_some(info.dwTime)
}

pub struct Watch {
    id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    pub fn new(changes: Arc<Changes>) -> Result<Self> {
        // Before the hooks run, the system's own figure is the best there is.
        if let Some(tick) = last_input() {
            // SAFETY: read the tick counters.
            let (now, short) = unsafe { (GetTickCount64(), GetTickCount()) };
            let at = now.saturating_sub(u64::from(short.wrapping_sub(tick)));
            // Keep a newer stamp another watch already took.
            LAST.fetch_max(at, Ordering::Relaxed);
            CALLED.store(tick, Ordering::Relaxed);
        }
        let (send, receive) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("watch".into())
            .spawn(move || {
                CHANGES.set(Some(changes));
                let mut message = MSG::default();
                // SAFETY: the first PeekMessage creates the queue that WM_QUIT
                // is posted to; hooks are removed by their guards.
                unsafe {
                    let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
                    // Each is guarded as soon as it exists, so one failing does
                    // not leave another installed.
                    let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), None, 0).map(Hook);
                    let pointer = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), None, 0).map(Hook);
                    let (Ok(_keys), Ok(_pointer)) = (keys, pointer) else {
                        return;
                    };
                    let windows = Events::new(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND);
                    let objects =
                        Events::new(EVENT_OBJECT_CREATE, EVENT_OBJECT_TEXTSELECTIONCHANGED);
                    let console = Events::new(EVENT_CONSOLE_CARET, EVENT_CONSOLE_END_APPLICATION);
                    let (Some(_windows), Some(_objects), Some(_console)) =
                        (windows, objects, console)
                    else {
                        return;
                    };
                    if send.send(GetCurrentThreadId()).is_ok() {
                        while GetMessageW(&mut message, None, 0, 0).0 > 0 {}
                    }
                }
            })?;
        match receive.recv_timeout(Duration::from_secs(2)) {
            Ok(id) => Ok(Self {
                id,
                thread: Some(thread),
            }),
            Err(_) => bail!("Windows refused the input hooks (is there an interactive desktop?)"),
        }
    }

    pub fn idle(&self) -> Result<Duration> {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err(anyhow!("the input watch stopped"));
        }
        // Windows drops a slow hook without saying so, and calls none for the
        // secure desktop or an elevated window: input it counted and the hooks
        // never got means the person can no longer be seen.
        let tick = last_input().ok_or_else(|| anyhow!("Windows would not say when input was"))?;
        let ahead = tick.wrapping_sub(CALLED.load(Ordering::Relaxed)) as i32;
        if ahead > LAG as i32 {
            bail!("input is arriving that the hooks do not see (an elevated window, the secure desktop, or Windows removed them)");
        }
        // SAFETY: reads the tick counter.
        let now = unsafe { GetTickCount64() };
        Ok(Duration::from_millis(
            now.saturating_sub(LAST.load(Ordering::Relaxed)),
        ))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        // SAFETY: the thread has a message queue, made before it reported its id.
        if unsafe { PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
            // The thread has ended; a panic in it has nothing left to clean up.
            let _ = thread.join();
        }
    }
}
