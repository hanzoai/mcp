//! End to end on a real desktop: a request in words to the visible change, the
//! platform's own delay included. Input goes only to the private display :87.
//!
//!   . the stage's environment (DISPLAY=:87, its bus and home), then
//!   cargo bench --bench desktop -- [--runs 20] [--seconds 60]
//!
//! The clock starts when the pilot is asked and stops at the first capture of
//! the window that differs. `platform` is the same press sent straight to the
//! control, so the two differ by what the engine adds.

mod support;

use hanzo_autopilot::brain::{Brain, Config};
use hanzo_autopilot::memory::Store;
use hanzo_autopilot::pilot::{Parts, Pilot};
use hanzo_autopilot::terminals::Watch;
use hanzo_autopilot::{Act, Event, Mode, Native, Rect, Window};
use hanzo_computer::native;
use serde_json::{json, Map};
use std::time::{Duration, Instant};

const DISPLAY: &str = ":87";

fn find(desk: &mut dyn Native, app: &str) -> anyhow::Result<Window> {
    desk.windows()?
        .into_iter()
        .filter(|w| w.app.to_lowercase().contains(app) && w.rect.w > 100 && w.rect.h > 100)
        .max_by_key(|w| w.rect.w * w.rect.h)
        .ok_or_else(|| anyhow::anyhow!("no {app} window on {DISPLAY}; start the stage first"))
}

/// Captures until the picture differs from `before`.
fn changed(desk: &mut dyn Native, rect: Rect, before: &[u8], since: Instant) -> anyhow::Result<Option<f64>> {
    while since.elapsed() < Duration::from_secs(3) {
        if desk.shot(Some(rect))?.rgba != before {
            return Ok(Some(since.elapsed().as_secs_f64() * 1e3));
        }
    }
    Ok(None)
}

fn still(desk: &mut dyn Native, rect: Rect) -> anyhow::Result<Vec<u8>> {
    let mut last = desk.shot(Some(rect))?.rgba;
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(60));
        let now = desk.shot(Some(rect))?.rgba;
        if now == last {
            break;
        }
        last = now;
    }
    Ok(last)
}

fn keys(chord: &[&str]) -> Act {
    Act::Keys {
        chord: chord.iter().map(|k| k.to_string()).collect(),
    }
}

fn main() -> anyhow::Result<()> {
    let display = std::env::var("DISPLAY").unwrap_or_default();
    if display != DISPLAY {
        println!("desktop sends input, so it runs only with DISPLAY={DISPLAY} (now {display:?}); nothing measured");
        return Ok(());
    }
    let report = support::Report::start("desktop");
    let runs = support::number("runs", 20);
    let seconds = support::number("seconds", 60) as u64;
    let mut eye = native()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("memory.db");
    let pilot = Pilot::start(move || {
        Ok(Parts {
            native: native()?,
            watch: Box::new(Watch::new()),
            store: Store::open(&path, 1)?,
            brain: Brain::new(Config {
                // All three are built-in commands: no model server is asked.
                local: support::NO_MODEL.into(),
                ..Config::default()
            })?,
        })
    })?;
    let events = pilot.subscribe();
    pilot.set_mode(Mode::Autopilot);
    // The request, the window it works on, and the keys that put it back.
    let cases: [(&str, &str, &[&str]); 3] = [
        ("press 7", "calculator", &["escape"]),
        ("type hello", "gedit", &["ctrl", "z"]),
        ("scroll down", "gedit", &["ctrl", "home"]),
    ];
    let mut results = Map::new();
    for (ask, app, undo) in cases {
        let window = match find(eye.as_mut(), app) {
            Ok(window) => window,
            Err(e) => {
                println!("{ask}: {e}");
                results.insert(ask.into(), json!({"error": e.to_string()}));
                continue;
            }
        };
        let (mut seen, mut said, mut platform) = (Vec::new(), Vec::new(), Vec::new());
        let (mut tried, mut details) = (0, Vec::new());
        let budget = Instant::now();
        while tried < runs && budget.elapsed() < Duration::from_secs(seconds / 3) {
            eye.act(&Act::Focus { window: window.id })?;
            eye.act(&keys(undo))?;
            let before = still(eye.as_mut(), window.rect)?;
            while events.try_recv().is_ok() {}
            tried += 1;
            let start = Instant::now();
            pilot.ask(ask);
            if let Some(ms) = changed(eye.as_mut(), window.rect, &before, start)? {
                seen.push(ms);
            }
            loop {
                match events.recv_timeout(Duration::from_secs(8)) {
                    Ok(Event::Ran { ok, detail, .. }) => {
                        if ok {
                            said.push(start.elapsed().as_secs_f64() * 1e3);
                        } else if !details.contains(&detail) {
                            details.push(detail);
                        }
                        break;
                    }
                    Ok(Event::Reply { text }) | Ok(Event::Paused { reason: text }) => {
                        if !details.contains(&text) {
                            details.push(text);
                        }
                        break;
                    }
                    Ok(Event::Proposed { verdict, .. }) => {
                        let text = format!("{verdict:?}");
                        if text != "Run" && !details.contains(&text) {
                            details.push(text);
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        // The same effect with no engine in the way.
        if ask == "press 7" {
            eye.act(&Act::Focus { window: window.id })?;
            let tree = eye.look(Some(window.id))?;
            if let Some(seven) = tree.elements.iter().find(|e| e.name == "7") {
                for _ in 0..tried.max(1) {
                    eye.act(&keys(undo))?;
                    let before = still(eye.as_mut(), window.rect)?;
                    let start = Instant::now();
                    eye.act(&Act::Press { element: seven.id })?;
                    if let Some(ms) = changed(eye.as_mut(), window.rect, &before, start)? {
                        platform.push(ms);
                    }
                }
            }
        }
        eye.act(&keys(undo))?;
        let effect = support::share(seen.len(), tried);
        let (seen, said, platform) = (support::timing(&seen), support::timing(&said), support::timing(&platform));
        support::show(&format!("{ask}: visible change seen"), &effect);
        support::show(&format!("{ask}: request to visible change"), &seen);
        support::show(&format!("{ask}: request to engine says done"), &said);
        support::show(&format!("{ask}: platform alone"), &platform);
        if !details.is_empty() {
            println!("  engine: {details:?}");
        }
        results.insert(
            ask.into(),
            json!({"visible": effect, "to_visible": seen, "to_done": said, "platform": platform, "engine": details}),
        );
    }
    pilot.stop();
    report.write(results.into())?;
    Ok(())
}
