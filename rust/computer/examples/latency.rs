//! How long each desktop operation takes, as JSON. Input is timed to the moment
//! a window of ours RECEIVES the event, not to the return of the call, and the
//! `xdotool` and `scrot` processes this crate replaced are timed the same way.
//!
//!   DISPLAY=:87 cargo run --release --example latency -- [runs] [input]
//!
//! `terminals` as a live desktop has it, one call a second, reading only:
//!
//!   DISPLAY=:0 cargo run --release --example latency -- [calls] scan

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
    use hanzo_computer::{native, Act, Button, Element, Native, Rect, Role, Shape};
    use std::process::Command;
    use std::time::Duration;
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
            let on = CreateWindowAux::new().override_redirect(1).background_pixel(s.white_pixel).event_mask(
                EventMask::BUTTON_PRESS
                    | EventMask::BUTTON_RELEASE
                    | EventMask::KEY_PRESS
                    | EventMask::KEY_RELEASE
                    | EventMask::EXPOSURE,
            );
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

        /// A window the window manager holds, which takes close requests.
        fn managed(title: &str) -> Result<Self> {
            let (x, n) = x11rb::connect(None)?;
            let s = &x.setup().roots[n];
            let window = x.generate_id()?;
            let on = CreateWindowAux::new().background_pixel(s.white_pixel).event_mask(EventMask::EXPOSURE);
            x.create_window(0, window, s.root, 500, 300, 300, 200, 0, WindowClass::INPUT_OUTPUT, 0, &on)?;
            let atom = |n: &str| -> Result<u32> { Ok(x.intern_atom(false, n.as_bytes())?.reply()?.atom) };
            let (protocols, delete) = (atom("WM_PROTOCOLS")?, atom("WM_DELETE_WINDOW")?);
            x11rb::wrapper::ConnectionExt::change_property32(
                &x,
                PropMode::REPLACE,
                window,
                protocols,
                AtomEnum::ATOM,
                &[delete],
            )?;
            let me = Self { x, window };
            me.title(title)?;
            me.x.map_window(window)?;
            me.x.flush()?;
            while !matches!(me.x.wait_for_event()?, Event::Expose(_)) {}
            Ok(me)
        }

        fn title(&self, title: &str) -> Result<()> {
            x11rb::wrapper::ConnectionExt::change_property8(
                &self.x,
                PropMode::REPLACE,
                self.window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                title.as_bytes(),
            )?;
            self.x.flush()?;
            Ok(())
        }

        fn until(&self, wanted: impl Fn(&Event) -> bool) -> Result<()> {
            while !wanted(&self.x.wait_for_event()?) {}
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
        after(name, runs, || Ok(()), &mut op)
    }

    /// Times `op` alone, with `before` run ahead of each.
    fn after(
        name: &str,
        runs: usize,
        mut before: impl FnMut() -> Result<()>,
        mut op: impl FnMut() -> Result<()>,
    ) -> Result<serde_json::Value> {
        for _ in 0..3 {
            before().with_context(|| name.to_owned())?;
            op().with_context(|| name.to_owned())?;
        }
        let mut ms = Vec::with_capacity(runs);
        for _ in 0..runs {
            before().with_context(|| name.to_owned())?;
            let t = Instant::now();
            op().with_context(|| name.to_owned())?;
            ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| (ms[((ms.len() - 1) as f64 * q).round() as usize] * 1e3).round() / 1e3;
        Ok(serde_json::json!({
            "op": name, "n": runs, "p50_ms": at(0.5), "p90_ms": at(0.9), "p95_ms": at(0.95), "max_ms": at(1.0),
        }))
    }

    fn run(program: &str, args: &[&str]) -> Result<()> {
        if !Command::new(program).args(args).status()?.success() {
            bail!("{program} failed");
        }
        Ok(())
    }

    fn scan(calls: usize) -> Result<()> {
        let mut desk = native()?;
        let (mut ms, mut found) = (Vec::new(), (usize::MAX, 0));
        for _ in 0..calls.max(1) {
            let t = Instant::now();
            let n = desk.terminals()?.len();
            ms.push(t.elapsed().as_secs_f64() * 1e3);
            found = (found.0.min(n), found.1.max(n));
            std::thread::sleep(Duration::from_secs(1));
        }
        let first = ms[0];
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| (ms[((ms.len() - 1) as f64 * q).round() as usize] * 1e3).round() / 1e3;
        println!(
            "terminals: n={calls} found={}..{} first={first:.2} p50={} p90={} max={} ms",
            found.0,
            found.1,
            at(0.5),
            at(0.9),
            at(1.0)
        );
        Ok(())
    }

    fn found(desk: &mut dyn Native, window: u64, fits: impl Fn(&Element) -> bool) -> Result<Element> {
        for _ in 0..100 {
            if let Ok(tree) = desk.look(Some(window)) {
                if let Some(e) = tree.elements.into_iter().find(|e| fits(e)) {
                    return Ok(e);
                }
            }
            desk.wait(Duration::from_millis(100))?;
        }
        bail!("no such control")
    }

    pub fn main() -> Result<()> {
        let runs = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(200usize);
        let few = (runs / 5).clamp(5, 40);
        if std::env::args().any(|a| a == "scan") {
            return scan(runs);
        }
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
            out.push(time("look, unchanged window", runs, || {
                controls = desk.look(None)?.elements.len();
                Ok(())
            })?);
        }
        out.push(time("screens", runs, || desk.screens().map(drop))?);
        out.push(time("over", runs, || desk.over(100, 100).map(drop))?);
        out.push(time("pointer", runs, || desk.pointer().map(drop))?);
        out.push(time("idle", runs, || desk.idle().map(drop))?);
        let area = Some(Rect { x: 0, y: 0, w: 400, h: 300 });
        if desk.read(area).is_ok() {
            out.push(time("read, 400x300", runs, || desk.read(area).map(drop))?);
            out.push(time("read, whole screen", 10, || desk.read(None).map(drop))?);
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
            let shift: Vec<String> = vec!["shift".into()];
            let (hold, release) = (Act::Hold { chord: shift.clone() }, Act::Release { chord: shift });
            let mut hold_ms = |name: &str, first: &Act, then: &Act, press: bool| -> Result<serde_json::Value> {
                let desk = std::cell::RefCell::new(&mut desk);
                after(
                    name,
                    runs,
                    || {
                        desk.borrow_mut().act(first)?;
                        sink.drain()
                    },
                    || {
                        desk.borrow_mut().act(then)?;
                        sink.until(|e| {
                            if press {
                                matches!(e, Event::KeyPress(_))
                            } else {
                                matches!(e, Event::KeyRelease(_))
                            }
                        })
                    },
                )
            };
            out.push(hold_ms("hold, received", &release, &hold, true)?);
            out.push(hold_ms("release, received", &hold, &release, false)?);
            desk.act(&release)?;
            sink.drain()?;
            let drag = Act::Drag { from: (60, 60), to: (200, 150), button: Button::Right };
            out.push(time("drag, right button, received", runs, || {
                desk.act(&drag)?;
                sink.until(|e| matches!(e, Event::ButtonRelease(_)))
            })?);
            sink.drain()?;
            let across = Act::Scroll { x: 100, y: 100, lines: 0, across: 1 };
            out.push(time("scroll sideways, received", runs, || {
                desk.act(&across)?;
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
            drop(sink);
            acts(desk.as_mut(), runs, &mut out)?;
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

    /// Set, menus, window acts, a changed window and waking.
    fn acts(desk: &mut dyn Native, runs: usize, out: &mut Vec<serde_json::Value>) -> Result<()> {
        let window = |desk: &mut dyn Native, title: &str| -> Result<u64> {
            for _ in 0..100 {
                if let Some(w) = desk.windows()?.into_iter().find(|w| w.title.contains(title)) {
                    return Ok(w.id);
                }
                desk.wait(Duration::from_millis(100))?;
            }
            bail!("no window {title}")
        };
        for (kind, title, role, values) in [
            ("--entry", "latency-entry", Role::Field, ["first words", "other words"]),
            ("--scale", "latency-scale", Role::Slider, ["20", "70"]),
        ] {
            let named = format!("--title={title}");
            let mut zenity = Command::new("zenity").args([kind, &named]).stdout(std::process::Stdio::null()).spawn()?;
            let id = window(desk, title)?;
            let element = found(desk, id, |e| e.role == role)?.id;
            let mut n = 0;
            let name = if role == Role::Field { "set, text field" } else { "set, slider" };
            out.push(time(name, runs, || {
                n += 1;
                desk.act(&Act::Set { element, value: values[n % 2].into() })
            })?);
            // Any act forgets what was read, so this reads the window again.
            let desk = std::cell::RefCell::new(&mut *desk);
            out.push(after(
                "look, changed window",
                runs,
                || desk.borrow_mut().act(&Act::Move { x: 5, y: 5 }),
                || desk.borrow_mut().look(Some(id)).map(drop),
            )?);
            zenity.kill()?;
            zenity.wait()?;
        }
        let with_menu = desk.windows()?.into_iter().find(|w| desk.menu(Some(w.id)).is_ok_and(|m| !m.is_empty()));
        if let Some(w) = with_menu {
            out.push(time("menu", runs, || desk.menu(Some(w.id)).map(drop))?);
        }
        let pane = Sink::managed("latency-window")?;
        let id = window(desk, "latency-window")?;
        let mut n = 0;
        out.push(time("place", runs, || {
            n += 1;
            let rect = Rect { x: 200 + (n % 2) * 100, y: 200, w: 400, h: 300 };
            desk.act(&Act::Place { window: id, rect })
        })?);
        if desk.act(&Act::Shape { window: id, shape: Shape::Maximized }).is_ok() {
            let mut n = 0;
            out.push(time("shape, maximize or restore", runs, || {
                n += 1;
                let shape = if n % 2 == 0 { Shape::Maximized } else { Shape::Normal };
                desk.act(&Act::Shape { window: id, shape })
            })?);
        }
        out.push(time("close, asked and received", runs, || {
            desk.act(&Act::Close { window: id })?;
            pane.until(|e| matches!(e, Event::ClientMessage(_)))
        })?);
        while desk.wait(Duration::from_millis(300))? {}
        let desk = std::cell::RefCell::new(desk);
        let mut n = 0;
        out.push(after(
            "wait, woken by a renamed window",
            runs,
            || {
                while desk.borrow_mut().wait(Duration::from_millis(5))? {}
                Ok(())
            },
            || {
                n += 1;
                pane.title(&format!("latency-window {n}"))?;
                desk.borrow_mut().wait(Duration::from_secs(1)).map(drop)
            },
        )?);
        Ok(())
    }
}
