//! How long each desktop operation takes, one JSON object to a line, each written
//! as soon as it is measured and with the load it was measured under. The
//! read-only part runs on every system, against a window of the named
//! application, or the window in front:
//!
//!   cargo run --release --example latency -- [runs] [application]
//!
//! On Linux, `input` also times input to the moment a window of ours RECEIVES the
//! event, not to the return of the call, and the `xdotool` and `scrot` processes
//! this crate replaced the same way:
//!
//!   DISPLAY=:87 cargo run --release --example latency -- [runs] input

use anyhow::{Context, Result};
use hanzo_computer::{native, Native, Rect, Role};
use serde_json::{json, Value};
use std::process::Command;
use std::time::Instant;

fn summary(name: &str, mut ms: Vec<f64>) -> Value {
    ms.sort_by(f64::total_cmp);
    let at = |q: f64| (ms[((ms.len() - 1) as f64 * q).round() as usize] * 1e3).round() / 1e3;
    json!({ "op": name, "n": ms.len(), "p50_ms": at(0.5), "p95_ms": at(0.95), "max_ms": at(1.0) })
}

fn time(name: &str, runs: usize, mut op: impl FnMut() -> Result<()>) -> Result<Value> {
    eprintln!("timing {name}");
    for _ in 0..3 {
        op().with_context(|| name.to_owned())?;
    }
    let mut ms = Vec::with_capacity(runs);
    for _ in 0..runs {
        let t = Instant::now();
        op().with_context(|| name.to_owned())?;
        ms.push(t.elapsed().as_secs_f64() * 1e3);
    }
    Ok(summary(name, ms))
}

/// The first look of a connection that has only listed the windows: what a look
/// costs when nothing is cached.
fn first_look(runs: usize, window: u64) -> Result<Value> {
    eprintln!("timing look, first");
    let mut ms = Vec::with_capacity(runs);
    for _ in 0..runs {
        let mut desk = native()?;
        desk.windows()?;
        let t = Instant::now();
        desk.look(Some(window))?;
        ms.push(t.elapsed().as_secs_f64() * 1e3);
    }
    Ok(summary("look, first", ms))
}

/// The load now, where the system says.
fn load() -> String {
    if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/loadavg").unwrap_or_default()
    } else if cfg!(target_os = "macos") {
        said("/usr/sbin/sysctl", &["-n", "vm.loadavg"])
    } else {
        String::new()
    }
    .trim()
    .to_string()
}

/// One measurement, written at once.
fn say(mut row: Value) {
    row["load"] = load().into();
    println!("{row}");
}

/// An operation this system or window may refuse: a refusal is said, not timed.
fn optional(result: Result<Value>) {
    match result {
        Ok(value) => say(value),
        Err(error) => eprintln!("not measured: {error:#}"),
    }
}

/// Everything that only reads.
fn reads(desk: &mut dyn Native, runs: usize, app: Option<&str>) -> Result<()> {
    let few = (runs / 5).clamp(5, 40);
    let looks = runs.min(40);
    let windows = desk.windows()?;
    let named = |w: &&hanzo_computer::Window| app.is_none_or(|app| w.app == app);
    let mut candidates: Vec<_> = windows.iter().filter(named).collect();
    candidates.sort_by_key(|w| !w.focused);
    // A window that cannot be read is said, with why, and the next one taken.
    let front = candidates
        .into_iter()
        .find(|w| match desk.look(Some(w.id)) {
            Ok(_) => true,
            Err(error) => {
                say(json!({
                    "unread": format!("{} {:?} {:?}", w.app, w.title, w.rect),
                    "why": format!("{error:#}"),
                }));
                false
            }
        })
        .with_context(|| {
            format!(
                "there is no window of {} to measure",
                app.unwrap_or("any application")
            )
        })?
        .clone();
    say(json!({
        "app": front.app, "in_front": front.focused, "window": format!("{:?} {:?}", front.title, front.rect),
        "host": said("hostname", &[]), "screens": format!("{:?}", desk.screens()?),
    }));
    say(time("windows", runs, || desk.windows().map(drop))?);
    say(first_look(looks, front.id)?);
    let elements = desk.look(Some(front.id))?.elements;
    say(time("look, unchanged", looks, || {
        desk.look(Some(front.id)).map(drop)
    })?);
    say(time("terminals, known", runs, || {
        desk.terminals().map(drop)
    })?);
    let shells = desk.terminals()?;
    let written = shells.first().or_else(|| {
        elements
            .iter()
            .find(|e| !e.secret && matches!(e.role, Role::Field | Role::Text))
    });
    if let Some(element) = written {
        let id = element.id;
        optional(time("text of one element, 4000 characters", looks, || {
            desk.text(id, 4000).map(drop)
        }));
    }
    say(time("capture, whole screen", few, || {
        desk.shot(None).map(drop)
    })?);
    let part = Rect {
        x: 0,
        y: 0,
        w: 400,
        h: 300,
    };
    say(time("capture, 400x300", looks, || {
        desk.shot(Some(part)).map(drop)
    })?);
    optional(time("read the window's words", few, || {
        desk.read(Some(front.rect)).map(drop)
    }));
    optional(time("menu", few, || desk.menu(Some(front.id)).map(drop)));
    say(json!({ "terminals": shells.len(), "controls": elements.len() }));
    Ok(())
}

/// What a command prints, empty when it cannot be run.
fn said(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn main() -> Result<()> {
    let runs = std::env::args()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(200usize)
        .max(1);
    let app = std::env::args().nth(2).filter(|a| a != "input");
    let mut desk = native()?;
    reads(desk.as_mut(), runs, app.as_deref())?;
    // Input moves the pointer and takes the keyboard, so it is asked for by
    // name.
    #[cfg(target_os = "linux")]
    if std::env::args().any(|a| a == "input") {
        input::measure(desk.as_mut(), runs)?
            .into_iter()
            .for_each(say);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod input {
    use super::time;
    use anyhow::{bail, Result};
    use hanzo_computer::{Act, Button, Native};
    use serde_json::Value;
    use std::process::Command;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::*;
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    struct Sink {
        x: RustConnection,
        window: u32,
    }

    impl Sink {
        /// A plain window of ours, on top, holding the keyboard.
        fn new() -> Result<Self> {
            let (x, n) = x11rb::connect(None)?;
            let s = &x.setup().roots[n];
            let window = x.generate_id()?;
            let on = CreateWindowAux::new()
                .override_redirect(1)
                .background_pixel(s.white_pixel)
                .event_mask(EventMask::BUTTON_PRESS | EventMask::KEY_PRESS | EventMask::EXPOSURE);
            x.create_window(
                0,
                window,
                s.root,
                20,
                20,
                300,
                200,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &on,
            )?;
            x.map_window(window)?;
            x.flush()?;
            while !matches!(x.wait_for_event()?, Event::Expose(_)) {}
            x.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)?
                .check()?;
            Ok(Self { x, window })
        }

        fn drain(&self) -> Result<()> {
            self.x.get_input_focus()?.reply()?;
            while self.x.poll_for_event()?.is_some() {}
            Ok(())
        }

        /// Blocks until `n` presses have arrived.
        fn presses(&self, n: usize) -> Result<()> {
            let mut left = n;
            while left > 0 {
                if matches!(
                    self.x.wait_for_event()?,
                    Event::ButtonPress(_) | Event::KeyPress(_)
                ) {
                    left -= 1;
                }
            }
            Ok(())
        }
    }

    impl Drop for Sink {
        fn drop(&mut self) {
            let _ = self.x.destroy_window(self.window);
            let _ = self.x.flush();
        }
    }

    fn run(program: &str, args: &[&str]) -> Result<()> {
        if !Command::new(program).args(args).status()?.success() {
            bail!("{program} failed");
        }
        Ok(())
    }

    pub fn measure(desk: &mut dyn Native, runs: usize) -> Result<Vec<Value>> {
        let few = (runs / 5).clamp(5, 40);
        let mut out = Vec::new();
        let sink = Sink::new()?;
        let click = Act::Click {
            x: 100,
            y: 100,
            button: Button::Left,
            count: 1,
        };
        out.push(time("click, received", runs, || {
            desk.act(&click)?;
            sink.presses(1)
        })?);
        sink.drain()?;
        out.push(time("click, received, xdotool", few, || {
            run("xdotool", &["mousemove", "100", "100", "click", "1"])?;
            sink.presses(1)
        })?);
        sink.drain()?;
        let key = Act::Keys {
            chord: vec!["a".into()],
        };
        out.push(time("key, received", runs, || {
            desk.act(&key)?;
            sink.presses(1)
        })?);
        sink.drain()?;
        out.push(time("key, received, xdotool", few, || {
            run("xdotool", &["key", "a"])?;
            sink.presses(1)
        })?);
        sink.drain()?;
        let line = "the quick brown fox jumps over the lazy dog";
        let kind = Act::Type { text: line.into() };
        out.push(time("type 43 characters, received", few, || {
            desk.act(&kind)?;
            sink.presses(line.len())
        })?);
        sink.drain()?;
        out.push(time(
            "type 43 characters, received, xdotool",
            few.min(10),
            || {
                run("xdotool", &["type", "--delay", "0", "--", line])?;
                sink.presses(line.len())
            },
        )?);
        let shot = std::env::temp_dir().join(format!("latency-{}.png", std::process::id()));
        let path = shot.to_string_lossy().into_owned();
        out.push(time("capture, whole screen, scrot", few.min(10), || {
            run("scrot", &["-o", &path])
        })?);
        let _ = std::fs::remove_file(&shot);
        Ok(out)
    }
}
