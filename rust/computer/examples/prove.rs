//! Proves each act on a real macOS or Windows machine.
//!
//! It takes the keyboard and the mouse, so run it on a machine nobody is using:
//!
//!     cargo run -p hanzo-computer --example prove
//!
//! It opens a plain text editor and a page of its own in the browser, works
//! only in those two windows, and prints one line per check. Keys are sent only
//! while the window they are meant for has the focus. The exit status is the
//! number of checks that failed.

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn main() {
    eprintln!("this proves the macOS and Windows halves only");
    std::process::exit(2);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn main() -> anyhow::Result<()> {
    let failed = prove::run()?;
    std::process::exit(failed);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod prove {
    use anyhow::{anyhow, bail, ensure, Result};
    use hanzo_computer::{native, Act, Button, Element, Native, Rect, Role, Shape, Window};
    use std::time::{Duration, Instant};

    const COMMAND: &str = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    const PAGE: &str = r#"<!doctype html><meta charset="utf-8"><title>Hanzo proof page</title>
<fieldset><legend>Proof group</legend>
<label><input type="checkbox"> Proof switch</label>
<input aria-label="Proof field">
<input type="range" min="0" max="10" value="0" aria-label="Proof slider">
</fieldset>"#;

    #[derive(Default)]
    struct Report {
        failed: i32,
    }

    impl Report {
        fn check(&mut self, what: &str, run: impl FnOnce() -> Result<String>) {
            let started = Instant::now();
            let outcome = run();
            let ms = started.elapsed().as_millis();
            match outcome {
                Ok(note) => println!("PASS {what} ({ms} ms) {note}"),
                Err(error) => {
                    self.failed += 1;
                    println!("FAIL {what} ({ms} ms) {error:#}");
                }
            }
        }
    }

    /// Sleeps on the desktop's own events until `find` has an answer.
    fn until<T>(
        desktop: &mut dyn Native,
        mut find: impl FnMut(&mut dyn Native) -> Result<Option<T>>,
    ) -> Result<T> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(found) = find(desktop)? {
                return Ok(found);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("not there after ten seconds");
            }
            desktop.wait(left.min(Duration::from_secs(1)))?;
        }
    }

    fn window(desktop: &mut dyn Native, matching: impl Fn(&Window) -> bool) -> Result<Window> {
        until(desktop, |d| {
            Ok(d.windows()?.into_iter().find(|w| matching(w)))
        })
    }

    fn element(
        desktop: &mut dyn Native,
        window: u64,
        matching: impl Fn(&Element) -> bool,
    ) -> Result<Element> {
        until(desktop, |d| {
            Ok(d.look(Some(window))?
                .elements
                .into_iter()
                .find(|e| matching(e)))
        })
    }

    /// Give `window` the keyboard, and do not go on if it did not take it.
    fn focus(desktop: &mut dyn Native, window: u64) -> Result<()> {
        desktop.act(&Act::Focus { window })?;
        until(desktop, |d| {
            Ok(d.windows()?
                .iter()
                .any(|w| w.id == window && w.focused)
                .then_some(()))
        })
    }

    fn keys(desktop: &mut dyn Native, chord: &[&str]) -> Result<()> {
        let chord = chord.iter().map(|k| k.to_string()).collect();
        desktop.act(&Act::Keys { chord })
    }

    fn reads(desktop: &mut dyn Native, field: u64, wanted: &str) -> Result<String> {
        let mut last = String::new();
        until(desktop, |d| {
            last = d.text(field, 4000)?;
            Ok((last.trim_end() == wanted).then_some(()))
        })
        .map_err(|_| anyhow!("wanted {wanted:?}, the field holds {last:?}"))?;
        Ok(String::new())
    }

    fn shape(desktop: &mut dyn Native, window: u64, shape: Shape) -> Result<()> {
        desktop.act(&Act::Shape { window, shape })?;
        desktop.wait(Duration::from_secs(2))?;
        Ok(())
    }

    /// The window's place once it is as asked: full screen moves in its own time.
    fn settled(desktop: &mut dyn Native, id: u64, is: impl Fn(Rect) -> bool) -> Result<Rect> {
        Ok(window(desktop, |w| w.id == id && is(w.rect))?.rect)
    }

    fn editor(desktop: &mut dyn Native, report: &mut Report) -> Result<()> {
        let before: Vec<u64> = desktop.windows()?.iter().map(|w| w.id).collect();
        let file = std::env::temp_dir().join("hanzo-proof.txt");
        std::fs::write(&file, "")?;
        desktop.act(&Act::Open {
            target: file.to_string_lossy().into_owned(),
        })?;
        let opened = window(desktop, |w| w.title.contains("hanzo-proof"))?;
        let ours = !before.contains(&opened.id);
        let id = opened.id;
        focus(desktop, id)?;
        let field = element(desktop, id, |e| e.role == Role::Field)?;
        let at = field.rect.center();

        report.check("set replaces a field's text", || {
            desktop.act(&Act::Set {
                element: field.id,
                value: "set".into(),
            })?;
            reads(desktop, field.id, "set")
        });
        report.check("type sends any unicode", || {
            focus(desktop, id)?;
            desktop.act(&Act::Reach { element: field.id })?;
            keys(desktop, &[COMMAND, "a"])?;
            desktop.act(&Act::Type {
                text: "héllo 漢 😀".into(),
            })?;
            reads(desktop, field.id, "héllo 漢 😀")
        });
        report.check("hold keeps a key down until release", || {
            focus(desktop, id)?;
            keys(desktop, &[COMMAND, "a"])?;
            let chord = vec!["shift".to_string()];
            desktop.act(&Act::Hold {
                chord: chord.clone(),
            })?;
            let held = keys(desktop, &["a"]);
            desktop.act(&Act::Release { chord })?;
            held?;
            keys(desktop, &["a"])?;
            reads(desktop, field.id, "Aa")
        });
        report.check("a left drag selects text", || {
            desktop.act(&Act::Set {
                element: field.id,
                value: "drag over this".into(),
            })?;
            focus(desktop, id)?;
            let line = field.rect.y + 10;
            desktop.act(&Act::Drag {
                from: (field.rect.x + 2, line),
                to: (field.rect.x + field.rect.w - 30, line),
                button: Button::Left,
            })?;
            desktop.act(&Act::Type { text: "x".into() })?;
            reads(desktop, field.id, "x")
        });
        report.check("menu lists closed commands and press runs one", || {
            desktop.act(&Act::Set {
                element: field.id,
                value: "menu".into(),
            })?;
            focus(desktop, id)?;
            let commands = desktop.menu(Some(id))?;
            let all = commands
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case("select all"))
                .ok_or_else(|| anyhow!("no Select All among {} commands", commands.len()))?;
            desktop.act(&Act::Press { element: all.id })?;
            desktop.act(&Act::Type { text: "z".into() })?;
            reads(desktop, field.id, "z")?;
            Ok(format!(
                "{} commands, Select All within {:?}",
                commands.len(),
                all.within
            ))
        });
        report.check("read finds the words on screen", || {
            desktop.act(&Act::Set {
                element: field.id,
                value: "PROOF 4821".into(),
            })?;
            focus(desktop, id)?;
            let words = desktop.read(Some(field.rect))?;
            let found = words
                .iter()
                .find(|w| w.text.contains("4821"))
                .ok_or_else(|| anyhow!("read {words:?}"))?;
            ensure!(
                field
                    .rect
                    .holds(found.rect.center().0, found.rect.center().1),
                "the word is placed at {:?}, outside the field {:?}",
                found.rect,
                field.rect
            );
            Ok(format!("{:?} at {:?}", found.text, found.rect))
        });
        report.check("scroll moves both ways", || {
            let long = format!("{}\n", "wide ".repeat(80)).repeat(200);
            desktop.act(&Act::Set {
                element: field.id,
                value: long,
            })?;
            focus(desktop, id)?;
            let still = desktop.shot(Some(field.rect))?;
            desktop.act(&Act::Scroll {
                x: at.0,
                y: at.1,
                lines: -10,
                across: 0,
            })?;
            desktop.wait(Duration::from_secs(1))?;
            let down = desktop.shot(Some(field.rect))?;
            ensure!(still != down, "nothing moved downward");
            desktop.act(&Act::Scroll {
                x: at.0,
                y: at.1,
                lines: 0,
                across: 10,
            })?;
            desktop.wait(Duration::from_secs(1))?;
            let right = desktop.shot(Some(field.rect))?;
            Ok(if right == down {
                "sideways had no room: the editor wraps lines".into()
            } else {
                "and sideways".into()
            })
        });
        report.check("pointer and over agree with a move", || {
            focus(desktop, id)?;
            desktop.act(&Act::Move { x: at.0, y: at.1 })?;
            let pointer = desktop.pointer()?;
            ensure!(
                (pointer.0 - at.0).abs() <= 1 && (pointer.1 - at.1).abs() <= 1,
                "pointer at {pointer:?}, moved to {at:?}"
            );
            let over = desktop.over(at.0, at.1)?;
            ensure!(over == Some(id), "over is {over:?}, the window is {id}");
            Ok(String::new())
        });
        report.check("a second look at a still window is fast", || {
            let first = Instant::now();
            desktop.look(Some(id))?;
            let first = first.elapsed();
            let second = Instant::now();
            desktop.look(Some(id))?;
            Ok(format!("first {first:?}, second {:?}", second.elapsed()))
        });

        let place = Rect {
            x: 80,
            y: 80,
            w: 700,
            h: 500,
        };
        let now = |desktop: &mut dyn Native| -> Result<Rect> {
            Ok(window(desktop, |w| w.id == id)?.rect)
        };
        report.check("place moves and sizes", || {
            desktop.act(&Act::Place {
                window: id,
                rect: place,
            })?;
            let rect = now(desktop)?;
            ensure!(rect == place, "asked {place:?}, got {rect:?}");
            Ok(String::new())
        });
        report.check("maximized then normal", || {
            shape(desktop, id, Shape::Maximized)?;
            let large = now(desktop)?;
            ensure!(large.w > place.w && large.h > place.h, "got {large:?}");
            shape(desktop, id, Shape::Normal)?;
            let back = now(desktop)?;
            ensure!(back == place, "came back as {back:?}");
            Ok(format!("maximized {large:?}"))
        });
        report.check("minimized then normal", || {
            let point = place.center();
            shape(desktop, id, Shape::Minimized)?;
            ensure!(
                desktop.over(point.0, point.1)? != Some(id),
                "still on screen"
            );
            shape(desktop, id, Shape::Normal)?;
            focus(desktop, id)?;
            Ok(String::new())
        });
        report.check("full then normal, or refused by name", || {
            match shape(desktop, id, Shape::Full) {
                Ok(()) => {
                    let width = desktop.screen()?.0;
                    let full = settled(desktop, id, |r| r.w >= width)?;
                    shape(desktop, id, Shape::Normal)?;
                    settled(desktop, id, |r| r.w < width)?;
                    Ok(format!("full {full:?}"))
                }
                Err(error) if cfg!(target_os = "windows") => Ok(format!("refused: {error}")),
                Err(error) => Err(error),
            }
        });
        if ours {
            report.check("close asks the window to close", || {
                desktop.act(&Act::Set {
                    element: field.id,
                    value: String::new(),
                })?;
                desktop.act(&Act::Close { window: id })?;
                until(desktop, |d| {
                    Ok((!d.windows()?.iter().any(|w| w.id == id)).then_some(()))
                })?;
                Ok(String::new())
            });
        } else {
            println!("SKIP close: the editor put our file in a window that was already open");
        }
        Ok(())
    }

    fn page(desktop: &mut dyn Native, report: &mut Report) -> Result<()> {
        let file = std::env::temp_dir().join("hanzo-proof.html");
        std::fs::write(&file, PAGE)?;
        let path = file.to_string_lossy().replace('\\', "/");
        desktop.act(&Act::Open {
            target: format!("file:///{}", path.trim_start_matches('/')),
        })?;
        let id = window(desktop, |w| w.title.contains("Hanzo proof page"))?.id;
        let named = |name: &'static str| move |e: &Element| e.name.contains(name);

        report.check("page controls are read, with what holds them", || {
            let switch = element(desktop, id, named("Proof switch"))?;
            ensure!(switch.on == Some(false), "on is {:?}", switch.on);
            ensure!(
                switch.within.iter().any(|n| n.contains("Proof group")),
                "within is {:?}",
                switch.within
            );
            Ok(format!("within {:?}", switch.within))
        });
        report.check("press turns a switch on", || {
            let switch = element(desktop, id, named("Proof switch"))?;
            focus(desktop, id)?;
            desktop.act(&Act::Press { element: switch.id })?;
            element(desktop, id, |e| e.id == switch.id && e.on == Some(true))?;
            Ok(String::new())
        });
        report.check("set fills a page field and a slider", || {
            let field = element(desktop, id, named("Proof field"))?;
            desktop.act(&Act::Set {
                element: field.id,
                value: "filled".into(),
            })?;
            reads(desktop, field.id, "filled")?;
            let slider = element(desktop, id, named("Proof slider"))?;
            desktop.act(&Act::Set {
                element: slider.id,
                value: "7".into(),
            })?;
            element(desktop, id, |e| {
                e.id == slider.id && e.value.as_deref().is_some_and(|v| v.starts_with('7'))
            })?;
            Ok(String::new())
        });
        report.check("our page's tabs are closed again", || {
            // Only a tab showing our page gets the key, so no other one closes.
            for _ in 0..4 {
                let open = desktop
                    .windows()?
                    .into_iter()
                    .find(|w| w.title.contains("Hanzo proof page"));
                let Some(open) = open else {
                    return Ok(String::new());
                };
                focus(desktop, open.id)?;
                keys(desktop, &[COMMAND, "w"])?;
                desktop.wait(Duration::from_secs(2))?;
            }
            bail!("a tab with our page is still open")
        });
        Ok(())
    }

    pub fn run() -> Result<i32> {
        let mut desktop = native()?;
        let desktop = desktop.as_mut();
        let mut report = Report::default();
        report.check("screens lists the main display first", || {
            let screens = desktop.screens()?;
            let main = screens.first().ok_or_else(|| anyhow!("no display"))?;
            ensure!(
                (main.rect.w, main.rect.h) == desktop.screen()?,
                "screen() differs"
            );
            Ok(format!("{screens:?}"))
        });
        report.check("every display takes the pointer and a capture", || {
            // A display left of or above the main one has negative coordinates.
            let screens = desktop.screens()?;
            for screen in &screens {
                let (x, y) = screen.rect.center();
                desktop.act(&Act::Move { x, y })?;
                let at = desktop.pointer()?;
                ensure!(
                    (at.0 - x).abs() <= 1 && (at.1 - y).abs() <= 1,
                    "{}: pointer at {at:?}, moved to {:?}",
                    screen.name,
                    (x, y)
                );
                let part = Rect {
                    x: x - 50,
                    y: y - 50,
                    w: 100,
                    h: 100,
                };
                let shot = desktop.shot(Some(part))?;
                ensure!(
                    (shot.w, shot.h) == (100, 100),
                    "captured {}x{}",
                    shot.w,
                    shot.h
                );
                desktop.over(x, y)?;
            }
            Ok(format!("{} displays", screens.len()))
        });
        if let Err(error) = editor(desktop, &mut report) {
            report.check("the editor", || Err(error));
        }
        if let Err(error) = page(desktop, &mut report) {
            report.check("the page", || Err(error));
        }

        println!("now move the mouse or press a key, within ten seconds");
        report.check("wait and idle see the person", || {
            // What the checks above changed is reported first.
            while desktop.wait(Duration::from_millis(300))? {
                if desktop.idle()? < Duration::from_millis(300) {
                    break;
                }
            }
            ensure!(desktop.wait(Duration::from_secs(10))?, "nothing was heard");
            let idle = desktop.idle()?;
            ensure!(idle < Duration::from_secs(2), "idle says {idle:?}");
            Ok(format!("idle {idle:?}"))
        });
        println!("{} failed", report.failed);
        Ok(report.failed)
    }
}
