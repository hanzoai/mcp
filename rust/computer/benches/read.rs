//! Reading real applications: a window the first time and unchanged, and every
//! terminal. It only reads, so it may look at the person's own display. Window
//! titles and control names are never written down.
//!
//!   cargo bench --bench read -- [--runs 30] [--seconds 40]

#[path = "../../autopilot/benches/support/mod.rs"]
mod support;

use hanzo_computer::native;
use serde_json::json;
use std::time::{Duration, Instant};

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
}

fn main() -> anyhow::Result<()> {
    let report = support::Report::start("read");
    let runs = support::number("runs", 30);
    let seconds = support::number("seconds", 40) as u64;
    let mut desk = native()?;
    let windows = desk.windows()?;
    let (mut rows, mut firsts, mut again) = (Vec::new(), Vec::new(), Vec::new());
    let budget = Instant::now();
    for window in &windows {
        if budget.elapsed() > Duration::from_secs(seconds) {
            break;
        }
        // "First" is the first read a new connection makes of the window.
        let mut fresh = native()?;
        let start = Instant::now();
        let Ok(tree) = fresh.look(Some(window.id)) else {
            continue;
        };
        let first = ms(start);
        let mut times = Vec::new();
        for _ in 0..runs {
            if budget.elapsed() > Duration::from_secs(seconds) {
                break;
            }
            let start = Instant::now();
            if fresh.look(Some(window.id)).is_err() {
                break;
            }
            times.push(ms(start));
        }
        firsts.push(first);
        again.extend_from_slice(&times);
        let row = json!({
            "app": window.app, "controls": tree.elements.len(),
            "first_ms": first, "unchanged": support::timing(&times),
        });
        println!(
            "{:<28} {:>4} controls  first {first:>9.1} ms",
            window.app,
            tree.elements.len()
        );
        support::show("  unchanged", &row["unchanged"]);
        rows.push(row);
    }

    // Every terminal, from a connection that has never looked: the full walk.
    let (mut cold, mut found) = (Vec::new(), Vec::new());
    let budget = Instant::now();
    while cold.len() < 12 && budget.elapsed() < Duration::from_secs(seconds) {
        let mut fresh = native()?;
        let start = Instant::now();
        let terminals = fresh.terminals()?;
        cold.push(ms(start));
        found.push(terminals.len());
    }
    // The same question asked again and again, as a watching pilot asks it: any
    // full walk the backend repeats on its own is inside these.
    let mut desk = native()?;
    desk.terminals()?;
    let mut steady = Vec::new();
    let budget = Instant::now();
    while budget.elapsed() < Duration::from_secs(seconds) {
        let start = Instant::now();
        desk.terminals()?;
        steady.push(ms(start));
        std::thread::sleep(Duration::from_millis(250));
    }
    let (first, unchanged) = (support::timing(&firsts), support::timing(&again));
    let (cold, steady) = (support::timing(&cold), support::timing(&steady));
    support::show("window, first read", &first);
    support::show("window, unchanged", &unchanged);
    support::show("every terminal, new connection", &cold);
    support::show("every terminal, asked again", &steady);
    println!("terminals found: {found:?}; windows open: {}", windows.len());
    report.write(json!({
        "display": std::env::var("DISPLAY").ok(),
        "windows_open": windows.len(),
        "window_first": first, "window_unchanged": unchanged, "windows": rows,
        "terminals_new_connection": cold, "terminals_asked_again": steady,
        "terminals_found": found,
    }))?;
    Ok(())
}
