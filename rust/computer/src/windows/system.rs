//! Windows, processes and the COM apartment.

use super::common::{self, Target};
use crate::{Rect, Window};
use ::windows::core::{BOOL, HSTRING, PCWSTR, PWSTR};
use ::windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT};
use ::windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use ::windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use ::windows::Win32::System::Com::{
    CoDecrementMTAUsage, CoIncrementMTAUsage, CO_MTA_USAGE_COOKIE,
};
use ::windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use ::windows::Win32::UI::Shell::ShellExecuteW;
use ::windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, SetForegroundWindow, ShowWindow, GWL_EXSTYLE, SW_RESTORE,
    SW_SHOWNORMAL, WS_EX_TOOLWINDOW,
};
use anyhow::{anyhow, bail, Result};
use std::ffi::c_void;
use std::path::PathBuf;
use std::time::Duration;

/// Keeps the multithreaded apartment alive, so any thread may use UI Automation.
pub struct Apartment(CO_MTA_USAGE_COOKIE);

impl Apartment {
    pub fn new() -> Result<Self> {
        // SAFETY: the cookie is released once, in Drop.
        Ok(Self(unsafe { CoIncrementMTAUsage() }?))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // Nothing to do if releasing fails.
        // SAFETY: the cookie came from CoIncrementMTAUsage.
        let _ = unsafe { CoDecrementMTAUsage(self.0) };
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // Nothing to do if closing fails.
        // SAFETY: an open handle this value owns.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn process(pid: u32) -> Option<Handle> {
    // SAFETY: the returned handle is owned by `Handle`.
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .ok()
        .map(Handle)
}

pub fn hwnd(window: u64) -> HWND {
    // Window handles are 32 bits, sign extended.
    HWND(window as u32 as i32 as isize as *mut c_void)
}

pub fn number(window: HWND) -> u64 {
    u64::from(window.0 as usize as u32)
}

pub fn owner(window: HWND) -> (u32, u32) {
    let mut pid = 0;
    // SAFETY: `pid` is a valid slot; a dead window yields zeros.
    let thread = unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    (pid, thread)
}

pub fn class(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer length is passed with it.
    let n = unsafe { GetClassNameW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..n.max(0) as usize])
}

fn title(window: HWND) -> String {
    // SAFETY: the buffer is one longer than the reported length.
    unsafe {
        let n = GetWindowTextLengthW(window).max(0) as usize;
        let mut buffer = vec![0u16; n + 1];
        let n = GetWindowTextW(window, &mut buffer).max(0) as usize;
        String::from_utf16_lossy(&buffer[..n])
    }
}

fn program(pid: u32) -> String {
    let Some(process) = process(pid) else {
        return String::new();
    };
    let mut buffer = [0u16; 1024];
    let mut n = buffer.len() as u32;
    // SAFETY: the buffer and its length in characters are passed together.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut n,
        )
    };
    if ok.is_err() {
        return String::new();
    }
    PathBuf::from(String::from_utf16_lossy(&buffer[..n as usize]))
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

unsafe extern "system" fn collect(window: HWND, into: LPARAM) -> BOOL {
    // SAFETY: `into` is the vector `windows` passed, alive for the enumeration.
    let out = unsafe { &mut *(into.0 as *mut Vec<HWND>) };
    out.push(window);
    BOOL(1)
}

fn ordinary(window: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the attribute is a DWORD and its size is passed.
    unsafe {
        let hidden =
            DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4)
                .is_ok()
                && cloaked != 0;
        IsWindowVisible(window).as_bool()
            && !hidden
            && GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
    }
}

/// The titled application windows, front to back.
pub fn windows() -> Result<Vec<Window>> {
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: the callback runs only during this call, while `all` is borrowed.
    unsafe { EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize)) }?;
    // SAFETY: no arguments.
    let front = unsafe { GetForegroundWindow() };
    let mut out = Vec::new();
    for window in all.into_iter().filter(|w| ordinary(*w)) {
        let (pid, _) = owner(window);
        let title = title(window);
        // The desktop itself is not a window anyone works in.
        if title.is_empty() || pid == std::process::id() || class(window) == "Progman" {
            continue;
        }
        let mut r = RECT::default();
        // A window that closed meanwhile is left out.
        // SAFETY: `r` is a valid slot.
        if unsafe { GetWindowRect(window, &mut r) }.is_err() {
            continue;
        }
        out.push(Window {
            id: number(window),
            pid,
            app: program(pid),
            title,
            rect: Rect {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            },
            focused: window == front,
        });
    }
    Ok(out)
}

pub fn focus(window: HWND) -> Result<()> {
    // SAFETY: plain window management calls; a dead handle makes them fail.
    unsafe {
        if !IsWindow(Some(window)).as_bool() {
            bail!("the window is gone");
        }
        if IsIconic(window).as_bool() {
            // Returns the previous visibility, not success.
            let _ = ShowWindow(window, SW_RESTORE);
        }
        // Windows gives the foreground only to the thread that has it; sharing
        // its input queue for the call counts as being that thread.
        let here = GetCurrentThreadId();
        let (_, there) = owner(GetForegroundWindow());
        let attached =
            there != 0 && there != here && AttachThreadInput(here, there, true).as_bool();
        // The outcome is checked below.
        let _ = BringWindowToTop(window);
        let _ = SetForegroundWindow(window);
        if attached {
            let _ = AttachThreadInput(here, there, false);
        }
        for _ in 0..20 {
            if GetForegroundWindow() == window {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    bail!("Windows would not give that window the foreground")
}

/// The mandatory integrity level of a process; `u32::MAX` when its token is
/// closed to us, `None` when the process cannot be opened at all.
fn integrity(pid: u32) -> Option<u32> {
    let process = process(pid)?;
    let mut token = HANDLE::default();
    // SAFETY: the token handle is owned by `Handle` below.
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) }.is_err() {
        return Some(u32::MAX);
    }
    let token = Handle(token);
    // u64 storage aligns the TOKEN_MANDATORY_LABEL written into it.
    let mut buffer = [0u64; 16];
    let mut used = 0;
    // SAFETY: the buffer and its byte length are passed together, and the SID
    // the label points at lies inside it.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            128,
            &mut used,
        )
        .ok()?;
        let label = &*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let count = *GetSidSubAuthorityCount(label.Label.Sid);
        Some(*GetSidSubAuthority(
            label.Label.Sid,
            u32::from(count.checked_sub(1)?),
        ))
    }
}

/// UIPI drops input and messages sent to a process of higher integrity.
pub fn elevated(pid: u32) -> bool {
    match (integrity(pid), integrity(std::process::id())) {
        (Some(theirs), Some(ours)) => theirs > ours,
        _ => false,
    }
}

pub const ELEVATED: &str = "the window belongs to an elevated process and Windows (UIPI) blocks this one: run it elevated too";

/// A Start menu shortcut called `name`.
fn shortcut(name: &str) -> Option<PathBuf> {
    let wanted = format!("{name}.lnk").to_lowercase();
    let mut folders: Vec<PathBuf> = ["APPDATA", "ProgramData"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|root| PathBuf::from(root).join("Microsoft\\Windows\\Start Menu\\Programs"))
        .collect();
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push(path);
            } else if entry.file_name().to_string_lossy().to_lowercase() == wanted {
                return Some(path);
            }
        }
    }
    None
}

pub fn open(target: &str) -> Result<()> {
    let target = target.trim();
    if target.is_empty() {
        return Err(anyhow!("nothing to open"));
    }
    // A name is a Start menu entry first, else whatever the shell makes of it.
    let found = matches!(common::target(target), Target::Name | Target::Bundle)
        .then(|| shortcut(target))
        .flatten()
        .map(|p| p.to_string_lossy().into_owned());
    let file = HSTRING::from(found.as_deref().unwrap_or(target));
    // SAFETY: both strings are null terminated and outlive the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("open"),
            &file,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Values up to 32 are error codes.
    if result.0 as usize <= 32 {
        bail!(
            "Windows could not open {target:?} (ShellExecute error {})",
            result.0 as usize
        );
    }
    Ok(())
}
