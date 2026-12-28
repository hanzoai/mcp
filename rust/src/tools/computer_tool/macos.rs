//! macOS. Windows, input, capture and text go through `hanzo-computer`; what is
//! left here is what that crate's contract has no word for: holding a key down,
//! dragging with another button, and managing a window by title.

use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::io::Write;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::sync_channel;
use std::thread;
use std::time::Duration;

use super::native::{Control, Extra};
use super::PlatformInfo;

/// Execute AppleScript safely by streaming script source on stdin (`osascript -`)
/// and passing all untrusted inputs as positional `argv` parameters (`on run argv`).
/// Zero string interpolation into AppleScript source.
pub(crate) fn run_osascript(script: &str, args: &[&str]) -> Result<Output> {
    let mut child = Command::new("osascript")
        .arg("-")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(script.as_bytes())?;
    }
    bounded(child, Duration::from_secs(10))
}

/// What `child` said, or its end: one that has not finished `within` is killed.
fn bounded(child: Child, within: Duration) -> Result<Output> {
    let pid = child.id().to_string();
    let (done, finished) = sync_channel(1);
    thread::spawn(move || done.send(child.wait_with_output()));
    match finished.recv_timeout(within) {
        Ok(out) => Ok(out?),
        Err(_) => {
            Command::new("/bin/kill").args(["-9", &pid]).status()?;
            Err(anyhow!(
                "osascript did not answer in {} s",
                within.as_secs_f32()
            ))
        }
    }
}

/// Check macOS Accessibility and Screen Recording permissions natively via Quartz / AX.
pub fn macos_permissions() -> (bool, bool) {
    // SAFETY: both only read this process's permission state.
    unsafe {
        (
            cg::AXIsProcessTrusted(),
            cg::CGPreflightScreenCaptureAccess(),
        )
    }
}

/// `hanzo-computer`'s mark on events it posts, so that `idle` does not take
/// these for the person's.
const TAG: i64 = 0x48_41_4e_5a_4f;
/// `kCGEventSourceUserData`.
const USER_DATA: u32 = 42;

mod cg {
    use std::ffi::c_void;

    pub const HID_EVENT_TAP: u32 = 0;
    pub type CGEventRef = *mut c_void;

    #[repr(C)]
    #[derive(Copy, Clone, Debug)]
    pub struct CGPoint {
        pub x: f64,
        pub y: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        pub fn CGEventCreateMouseEvent(
            source: *const c_void,
            mouseType: u32,
            mouseCursorPosition: CGPoint,
            mouseButton: u32,
        ) -> CGEventRef;
        pub fn CGEventCreateKeyboardEvent(
            source: *const c_void,
            virtualKey: u16,
            keyDown: bool,
        ) -> CGEventRef;
        pub fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
        pub fn CGEventPost(tap: u32, event: CGEventRef);
        pub fn CGPreflightScreenCaptureAccess() -> bool;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        pub fn AXIsProcessTrusted() -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        pub fn CFRelease(cf: *mut c_void);
    }
}

/// Tag, post and release an event this process created.
fn post(event: cg::CGEventRef) -> Result<()> {
    if event.is_null() {
        return Err(anyhow!("CoreGraphics could not create the event"));
    }
    // SAFETY: a non-null event we own one reference to, released here once.
    unsafe {
        cg::CGEventSetIntegerValueField(event, USER_DATA, TAG);
        cg::CGEventPost(cg::HID_EVENT_TAP, event);
        cg::CFRelease(event);
    }
    Ok(())
}

fn mouse(kind: u32, x: i32, y: i32, button: u32) -> Result<()> {
    let point = cg::CGPoint {
        x: x.into(),
        y: y.into(),
    };
    // SAFETY: a null source and by-value arguments.
    post(unsafe { cg::CGEventCreateMouseEvent(std::ptr::null(), kind, point, button) })
}

/// Key codes for holding and releasing one key.
fn get_key_code(key: &str) -> Option<u16> {
    let code = match key.to_lowercase().as_str() {
        "a" => 0x00,
        "s" => 0x01,
        "d" => 0x02,
        "f" => 0x03,
        "h" => 0x04,
        "g" => 0x05,
        "z" => 0x06,
        "x" => 0x07,
        "c" => 0x08,
        "v" => 0x09,
        "b" => 0x0b,
        "q" => 0x0c,
        "w" => 0x0d,
        "e" => 0x0e,
        "r" => 0x0f,
        "y" => 0x10,
        "t" => 0x11,
        "1" => 0x12,
        "2" => 0x13,
        "3" => 0x14,
        "4" => 0x15,
        "5" => 0x17,
        "6" => 0x16,
        "7" => 0x1a,
        "8" => 0x1c,
        "9" => 0x19,
        "0" => 0x1d,
        "-" => 0x1b,
        "=" => 0x18,
        "[" => 0x21,
        "]" => 0x1e,
        "\\" => 0x2a,
        ";" => 0x29,
        "'" => 0x27,
        "`" => 0x32,
        "," => 0x2b,
        "." => 0x2f,
        "/" => 0x2c,
        "o" => 0x1f,
        "u" => 0x20,
        "i" => 0x22,
        "p" => 0x23,
        "l" => 0x25,
        "j" => 0x26,
        "k" => 0x28,
        "n" => 0x2d,
        "m" => 0x2e,
        " " | "space" => 0x31,
        "return" | "enter" | "\n" | "\r" => 0x24,
        "tab" | "\t" => 0x30,
        "backspace" | "\x08" => 0x33,
        "escape" | "esc" => 0x35,
        "command" | "cmd" => 0x37,
        "shift" | "shiftleft" => 0x38,
        "shiftright" => 0x3c,
        "capslock" => 0x39,
        "option" | "alt" | "optionleft" | "altleft" => 0x3a,
        "optionright" | "altright" => 0x3d,
        "control" | "ctrl" | "ctrlleft" => 0x3b,
        "ctrlright" => 0x3e,
        "fn" => 0x3f,
        "f1" => 0x7a,
        "f2" => 0x78,
        "f3" => 0x63,
        "f4" => 0x76,
        "f5" => 0x60,
        "f6" => 0x61,
        "f7" => 0x62,
        "f8" => 0x64,
        "f9" => 0x65,
        "f10" => 0x6d,
        "f11" => 0x67,
        "f12" => 0x6f,
        "home" => 0x73,
        "end" => 0x77,
        "pageup" => 0x74,
        "pagedown" => 0x79,
        "delete" | "del" => 0x75,
        "left" => 0x7b,
        "right" => 0x7c,
        "down" => 0x7d,
        "up" => 0x7e,
        _ => return None,
    };
    Some(code)
}

#[derive(Default)]
pub struct MacOS;

pub type MacOSControl = Control<MacOS>;

impl Extra for MacOS {
    fn platform_info(&self) -> PlatformInfo {
        let (ax_trusted, screen_recording) = macos_permissions();
        let mut backends = HashMap::new();
        backends.insert("quartz".to_string(), true);
        backends.insert("accessibility".to_string(), ax_trusted);
        backends.insert("screen_recording".to_string(), screen_recording);
        backends.insert("xdotool".to_string(), false);
        backends.insert("scrot".to_string(), false);
        backends.insert("win32".to_string(), false);

        PlatformInfo {
            platform: "darwin".to_string(),
            native_available: true,
            backends,
        }
    }

    fn key(&self, key: &str, down: bool) -> Result<()> {
        let code = get_key_code(key).ok_or_else(|| anyhow!("Unknown key: {}", key))?;
        // SAFETY: a null source and by-value arguments.
        post(unsafe { cg::CGEventCreateKeyboardEvent(std::ptr::null(), code, down) })
    }

    fn drag(&self, start: (i32, i32), end: (i32, i32), button: &str) -> Result<()> {
        // Down, dragged and up event types, and the button number.
        let (down, dragged, up, number) = match button {
            "right" => (3, 7, 4, 1),
            "middle" => (25, 27, 26, 2),
            other => return Err(anyhow!("unknown mouse button: {other}")),
        };
        mouse(down, start.0, start.1, number)?;
        let steps = ((end.0 - start.0).abs().max((end.1 - start.1).abs()) / 10).clamp(1, 100);
        let moved = (1..=steps).try_for_each(|i| {
            std::thread::sleep(std::time::Duration::from_millis(2));
            let x = start.0 + (end.0 - start.0) * i / steps;
            let y = start.1 + (end.1 - start.1) * i / steps;
            mouse(dragged, x, y, number)
        });
        // The button comes up whatever happened on the way.
        mouse(up, end.0, end.1, number)?;
        moved
    }

    fn minimize_window(&self, title: &str) -> Result<bool> {
        let script = r#"
on run argv
    set needle to item 1 of argv
    tell application "System Events"
        set targetApp to first application process whose name contains needle
        tell targetApp
            set frontmost to true
            try
                click button 2 of window 1
                return "true"
            on error
                try
                    set value of attribute "AXMinimized" of window 1 to true
                    return "true"
                end try
            end try
        end tell
    end tell
    return "false"
end run
"#;
        let output = run_osascript(script, &[title])?;
        Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true")
    }

    fn maximize_window(&self, title: &str) -> Result<bool> {
        let script = r#"
on run argv
    set needle to item 1 of argv
    tell application "System Events"
        set targetApp to first application process whose name contains needle
        tell targetApp
            set frontmost to true
            try
                set value of attribute "AXFullScreen" of window 1 to true
                return "true"
            on error
                try
                    click button 2 of window 1
                    return "true"
                end try
            end try
        end tell
    end tell
    return "false"
end run
"#;
        let output = run_osascript(script, &[title])?;
        Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true")
    }

    fn resize_window(&self, title: &str, width: i32, height: i32) -> Result<bool> {
        let w = width.to_string();
        let h = height.to_string();
        let script = r#"
on run argv
    set needle to item 1 of argv
    set w to (item 2 of argv) as integer
    set h to (item 3 of argv) as integer
    tell application "System Events"
        set targetApp to first application process whose name contains needle
        tell targetApp
            try
                set size of window 1 to {w, h}
                return "true"
            end try
        end tell
    end tell
    return "false"
end run
"#;
        let output = run_osascript(script, &[title, &w, &h])?;
        Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true")
    }

    fn move_window(&self, title: &str, x: i32, y: i32) -> Result<bool> {
        let xs = x.to_string();
        let ys = y.to_string();
        let script = r#"
on run argv
    set needle to item 1 of argv
    set px to (item 2 of argv) as integer
    set py to (item 3 of argv) as integer
    tell application "System Events"
        set targetApp to first application process whose name contains needle
        tell targetApp
            try
                set position of window 1 to {px, py}
                return "true"
            end try
        end tell
    end tell
    return "false"
end run
"#;
        let output = run_osascript(script, &[title, &xs, &ys])?;
        Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true")
    }

    fn close_window(&self, title: &str) -> Result<bool> {
        let script = r#"
on run argv
    set needle to item 1 of argv
    tell application "System Events"
        set targetApp to first application process whose name contains needle
        tell targetApp
            set frontmost to true
            try
                click button 1 of window 1
                return "true"
            on error
                try
                    keystroke "w" using command down
                    return "true"
                end try
            end try
        end tell
    end tell
    return "false"
end run
"#;
        let output = run_osascript(script, &[title])?;
        Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_that_does_not_end_is_ended() {
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let start = std::time::Instant::now();
        assert!(bounded(child, Duration::from_millis(100)).is_err());
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn run_osascript_passes_untrusted_quotes_as_argv() {
        let tricky = r#"hello "quoted" & \ slash"#;
        let out =
            run_osascript("on run argv\nreturn item 1 of argv\nend run\n", &[tricky]).unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), tricky);
    }
}
