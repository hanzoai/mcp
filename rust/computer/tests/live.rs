//! The canvas on a screen of 2560 by 1440: what one changed cell costs, and the
//! whole of it. `cargo test --release -p hanzo-computer --test live -- --nocapture`

use hanzo_computer::canvas::Canvas;
use hanzo_computer::{Rect, Shot};
use std::time::{Duration, Instant};

const WHOLE: Rect = Rect {
    x: 0,
    y: 0,
    w: 2560,
    h: 1440,
};
/// One character of a terminal.
const CELL: Rect = Rect {
    x: 1000,
    y: 500,
    w: 10,
    h: 20,
};

/// Marks like lines of text, so that packing has something to do.
fn shot(area: Rect, ink: u8) -> Shot {
    let mut rgba = Vec::with_capacity((area.w * area.h * 4) as usize);
    for y in area.y..area.y + area.h {
        for x in area.x..area.x + area.w {
            let text = y % 20 > 5 && (x * 7 + y * 3) % 11 < 4;
            let value = if text { ink } else { 30 };
            rgba.extend_from_slice(&[value, value, value, 255]);
        }
    }
    Shot {
        w: area.w as u32,
        h: area.h as u32,
        rgba,
    }
}

fn filled() -> Canvas {
    let mut canvas = Canvas::new(2560, 1440, 100);
    assert!(canvas.paint(WHOLE, &shot(WHOLE, 200)));
    canvas
}

#[test]
fn a_first_watch_lacks_the_whole_picture() {
    let canvas = filled();
    for have in [0, 100, canvas.at() + 1] {
        assert_eq!(canvas.since(have), [WHOLE], "{have}");
    }
    assert!(canvas.since(canvas.at()).is_empty());
    assert!(Canvas::new(2560, 1440, 100).since(0).is_empty());
}

#[test]
fn one_changed_cell_is_one_small_rectangle() {
    let mut canvas = filled();
    let had = canvas.at();
    assert!(canvas.paint(CELL, &shot(CELL, 90)));
    let lacking = canvas.since(had);
    assert_eq!(lacking.len(), 1, "{lacking:?}");
    let r = lacking[0];
    assert!(r.w <= 64 && r.h <= 64, "{r:?}");
    assert!(r.holds(CELL.x, CELL.y) && r.holds(CELL.x + CELL.w - 1, CELL.y + CELL.h - 1));
    let (part, jpeg) = canvas.pack(r, u32::MAX).unwrap();
    assert_eq!((part, &jpeg[..2]), (r, &[0xff, 0xd8][..]));
}

#[test]
fn the_same_pixels_again_change_nothing() {
    let mut canvas = filled();
    let had = canvas.at();
    assert!(!canvas.paint(WHOLE, &shot(WHOLE, 200)));
    assert_eq!(canvas.at(), had);
    assert!(canvas.since(had).is_empty());
}

#[test]
fn three_changes_behind_is_the_joined_area_once() {
    let mut canvas = filled();
    let had = canvas.at();
    for ink in [90, 120, 150] {
        assert!(canvas.paint(CELL, &shot(CELL, ink)));
    }
    assert_eq!(canvas.at(), had + 3);
    assert_eq!(canvas.since(had), canvas.since(had + 2));
    assert_eq!(canvas.since(had).len(), 1);
}

#[test]
fn a_smaller_picture_covers_the_change() {
    let canvas = filled();
    assert_eq!(canvas.scaled(1600), (1600, 900));
    let (part, _) = canvas.pack(WHOLE, 1600).unwrap();
    assert_eq!((part.w, part.h), (1600, 900));
    let (part, _) = canvas.pack(CELL, 1600).unwrap();
    assert!(
        part.holds(625, 313) && part.w < 24 && part.h < 32,
        "{part:?}"
    );
}

fn timed(what: &str, mut run: impl FnMut()) {
    let mut times: Vec<Duration> = (0..20)
        .map(|_| {
            let start = Instant::now();
            run();
            start.elapsed()
        })
        .collect();
    times.sort();
    println!("{what}: median {:.2?}, worst {:.2?}", times[10], times[19]);
}

#[test]
fn the_cost_of_a_change_is_said() {
    let mut canvas = filled();
    let (mut ink, whole) = (0u8, [shot(WHOLE, 90), shot(WHOLE, 160)]);
    let cells = [shot(CELL, 90), shot(CELL, 160)];
    timed("one cell: compare, join, pack", || {
        ink ^= 1;
        let had = canvas.at();
        canvas.paint(CELL, &cells[ink as usize]);
        for area in canvas.since(had) {
            canvas.pack(area, u32::MAX).unwrap();
        }
    });
    timed("whole screen unchanged: compare", || {
        canvas.paint(WHOLE, &whole[0]);
    });
    timed("whole screen changed: compare, join, pack", || {
        ink ^= 1;
        let had = canvas.at();
        canvas.paint(WHOLE, &whole[ink as usize]);
        for area in canvas.since(had) {
            canvas.pack(area, u32::MAX).unwrap();
        }
    });
}
