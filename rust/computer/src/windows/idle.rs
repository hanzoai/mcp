//! When the person last touched the mouse or keyboard, from low-level hooks on
//! their own thread that skip injected events.

use ::windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use ::windows::Win32::System::SystemInformation::{GetTickCount, GetTickCount64};
use ::windows::Win32::System::Threading::GetCurrentThreadId;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED,
    LLMHF_LOWER_IL_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_QUIT,
};
use anyhow::{anyhow, bail, Result};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

/// `GetTickCount64` at the person's last event. Hooks carry no context, so it
/// is process wide.
static LAST: AtomicU64 = AtomicU64::new(0);

fn stamp() {
    // SAFETY: reads the tick counter.
    LAST.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
}

unsafe extern "system" fn keyboard(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION `l` points to a KBDLLHOOKSTRUCT.
        let event = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        if event.flags.0 & LLKHF_INJECTED.0 == 0 {
            stamp();
        }
    }
    // SAFETY: passes the arguments on unchanged.
    unsafe { CallNextHookEx(None, code, w, l) }
}

unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION `l` points to an MSLLHOOKSTRUCT.
        let event = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        if event.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) == 0 {
            stamp();
        }
    }
    // SAFETY: passes the arguments on unchanged.
    unsafe { CallNextHookEx(None, code, w, l) }
}

struct Hook(HHOOK);
impl Drop for Hook {
    fn drop(&mut self) {
        // Nothing to do if removal fails.
        // SAFETY: a hook this thread installed.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

pub struct Watch {
    id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    pub fn new() -> Result<Self> {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // Before the hooks run, the system's own figure is the best there is.
        // SAFETY: `info` carries its size.
        if unsafe { GetLastInputInfo(&mut info) }.as_bool() {
            // SAFETY: read the tick counters.
            let (now, short) = unsafe { (GetTickCount64(), GetTickCount()) };
            let at = now.saturating_sub(u64::from(short.wrapping_sub(info.dwTime)));
            // Keep a newer stamp another watch already took.
            LAST.fetch_max(at, Ordering::Relaxed);
        }
        let (send, receive) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("idle".into())
            .spawn(move || {
                let mut message = MSG::default();
                // SAFETY: the hooks are removed by their guards when the loop ends;
                // the first PeekMessage creates the queue WM_QUIT is posted to.
                unsafe {
                    let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
                    // Each is guarded as soon as it exists, so one failing does
                    // not leave the other installed.
                    let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), None, 0).map(Hook);
                    let pointer = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), None, 0).map(Hook);
                    let (Ok(_keys), Ok(_pointer)) = (keys, pointer) else {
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
            Err(_) => bail!(
                "Windows refused the low-level input hooks (is there an interactive desktop?)"
            ),
        }
    }

    pub fn idle(&self) -> Result<Duration> {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err(anyhow!("the input watch stopped"));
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
