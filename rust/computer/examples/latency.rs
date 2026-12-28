//! How long each desktop operation takes, as JSON. Input is timed to the moment
//! a window of ours RECEIVES the event, not to the return of the call, and the
//! `xdotool` and `scrot` processes this crate replaced are timed the same way.
//!
//!   DISPLAY=:87 cargo run --release --example latency -- [runs] [input]

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("measured on Linux only");
}

#[cfg(target_os = "linux")]
mod linux {
    use anyhow::{bail, Context, Result};
    use hanzo_computer::{native, Act, Button, Rect};
    use std::process::Command;
    use std::time::Instant;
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
            x.create_window(0, window, s.root, 20, 20, 300, 200, 0, WindowClass::INPUT_OUTPUT, 0, &on)?;
            x.map_window(window)?;
            x.flush()?;
            while !matches!(x.wait_for_event()?, Event::Expose(_)) {}
            x.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME)?.check()?;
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
                if matches!(self.x.wait_for_event()?, Event::ButtonPress(_) | Event::KeyPress(_)) {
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

    fn time(name: &str, runs: usize, mut op: impl FnMut() -> Result<()>) -> Result<serde_json::Value> {
        for _ in 0..3 {
            op().with_context(|| name.to_owned())?;
        }
        let mut ms = Vec::with_capacity(runs);
        for _ in 0..runs {
            let t = Instant::now();
            op().with_context(|| name.to_owned())?;
            ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| (ms[((ms.len() - 1) as f64 * q).round() as usize] * 1e3).round() / 1e3;
        Ok(serde_json::json!({ "op": name, "n": runs, "p50_ms": at(0.5), "p95_ms": at(0.95), "max_ms": at(1.0) }))
    }

    fn run(program: &str, args: &[&str]) -> Result<()> {
        if !Command::new(program).args(args).status()?.success() {
            bail!("{program} failed");
        }
        Ok(())
    }

    pub fn main() -> Result<()> {
        let runs = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(200usize);
        let few = (runs / 5).clamp(5, 40);
        // Input moves the pointer and takes the keyboard, so it is asked for by name.
        let input = std::env::args().any(|a| a == "input");
        let display = std::env::var("DISPLAY").unwrap_or_default();
        let mut desk = native()?;
        let mut out = Vec::new();
        out.push(time("windows", runs, || desk.windows().map(drop))?);
        out.push(time("terminals, known", runs, || desk.terminals().map(drop))?);
        let shells = desk.terminals()?;
        if let Some(t) = shells.first() {
            out.push(time("text of one terminal, 4000 characters", runs, || desk.text(t.id, 4000).map(drop))?);
        }
        let mut controls = 0;
        if desk.look(None).is_ok() {
            out.push(time("look: every control of a window", few, || {
                controls = desk.look(None)?.elements.len();
                Ok(())
            })?);
        }
        out.push(time("capture, whole screen", few, || desk.shot(None).map(drop))?);
        out.push(time("capture, 400x300", runs, || desk.shot(Some(Rect { x: 0, y: 0, w: 400, h: 300 })).map(drop))?);
        if input {
            let sink = Sink::new()?;
            let click = Act::Click { x: 100, y: 100, button: Button::Left, count: 1 };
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
            let key = Act::Keys { chord: vec!["a".into()] };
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
            out.push(time("type 43 characters, received, xdotool", few.min(10), || {
                run("xdotool", &["type", "--delay", "0", "--", line])?;
                sink.presses(line.len())
            })?);
            let shot = std::env::temp_dir().join(format!("latency-{}.png", std::process::id()));
            let path = shot.to_string_lossy().into_owned();
            out.push(time("capture, whole screen, scrot", few.min(10), || run("scrot", &["-o", &path]))?);
            let _ = std::fs::remove_file(&shot);
        }
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "host": host.trim(), "display": display, "load": load.trim(),
                "terminals": shells.len(), "controls": controls, "results": out,
            }))?
        );
        Ok(())
    }
}
