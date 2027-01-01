use std::time::Instant;

use super::*;
use crate::screen_stream::{PixelFormat, ScreenStreamConfig, ScreenStreamRingBuffer};

fn make_rgb_gradient(w: u32, h: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 3];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let off = (y * w as usize + x) * 3;
            buf[off] = ((x * 3 + y) & 0xFF) as u8;
            buf[off + 1] = ((x + y * 2) & 0xFF) as u8;
            buf[off + 2] = (((x ^ y) + 40) & 0xFF) as u8;
        }
    }
    buf
}

fn paint_rgb_rect(buf: &mut [u8], w: u32, x0: u32, y0: u32, x1: u32, y1: u32, delta: [u8; 3]) {
    for y in y0..y1 {
        for x in x0..x1 {
            let off = ((y as usize) * (w as usize) + (x as usize)) * 3;
            buf[off] = buf[off].wrapping_add(delta[0]);
            buf[off + 1] = buf[off + 1].wrapping_add(delta[1]);
            buf[off + 2] = buf[off + 2].wrapping_add(delta[2]);
        }
    }
}

#[test]
fn frame_delta_skips_static_and_localizes_dirty_tiles_in_16x9_and_28x28() {
    let (w, h) = (1280u32, 720u32);
    let base = make_rgb_gradient(w, h);

    for grid in [TileGrid::GRID_16X9, TileGrid::GRID_28X28] {
        let det = FrameDeltaDetector::with_grid(grid);
        let static_delta = det.detect(&base, &base, w, h, PixelFormat::Rgb8).unwrap();
        assert_eq!(static_delta.dirty_ratio, 0.0);
        assert!(static_delta.dirty_tiles.is_empty());
        assert!(static_delta.changed_rects.is_empty());
        assert!(static_delta.should_skip_vlm());

        let mut clicked = base.clone();
        paint_rgb_rect(&mut clicked, w, 960, 560, 1120, 640, [110, 110, 110]);
        let d = det.detect(&base, &clicked, w, h, PixelFormat::Rgb8).unwrap();
        assert!(!d.should_skip_vlm());
        assert!(d.dirty_ratio > 0.0 && d.dirty_ratio < 0.10);
        assert_eq!(d.changed_rects.len(), 1);
        assert!(
            d.changed_rects[0].contains(812, 833),
            "expected rect {:?} to contain button center",
            d.changed_rects[0]
        );
    }
}

#[test]
fn frame_delta_supports_rgba8_ignores_alpha_and_luma8() {
    let (w, h) = (160u32, 90u32);
    let rgba_a = vec![40u8; (w * h * 4) as usize];
    let mut rgba_b = rgba_a.clone();
    for px in rgba_b.chunks_exact_mut(4) {
        px[3] = 128;
    }
    let det = FrameDeltaDetector::with_grid(TileGrid::GRID_16X9);
    let alpha_only = det.detect(&rgba_a, &rgba_b, w, h, PixelFormat::Rgba8).unwrap();
    assert_eq!(alpha_only.dirty_ratio, 0.0);
    assert!(alpha_only.should_skip_vlm());

    let luma_a = vec![20u8; (w * h) as usize];
    let mut luma_b = luma_a.clone();
    for y in 0..10usize {
        for x in 0..10usize {
            luma_b[y * (w as usize) + x] = 200;
            luma_b[(80 + y) * (w as usize) + (150 + x)] = 200;
        }
    }
    let two = det.detect(&luma_a, &luma_b, w, h, PixelFormat::Luma8).unwrap();
    assert_eq!(two.changed_rects.len(), 2);
}

#[test]
fn action_verifier_classifies_all_four_outcomes_accurately() {
    let (w, h) = (1280u32, 720u32);
    let base = make_rgb_gradient(w, h);
    let verifier = ActionVerifier::default();

    let miss = verifier
        .verify(&base, &base, w, h, PixelFormat::Rgb8, ActionTarget::click(500, 500))
        .unwrap();
    assert_eq!(miss.outcome, ActionOutcome::NoVisualChange);
    assert_eq!(miss.roi_l1, 0.0);
    assert_eq!(miss.global_l1, 0.0);

    let mut local = base.clone();
    paint_rgb_rect(&mut local, w, 512, 288, 768, 468, [120, 120, 120]);
    let hit_local = verifier
        .verify(&base, &local, w, h, PixelFormat::Rgb8, ActionTarget::click(500, 525))
        .unwrap();
    assert_eq!(hit_local.outcome, ActionOutcome::ConfirmedLocal);
    assert!(hit_local.roi_l1 >= 0.30);

    let mut menu = base.clone();
    paint_rgb_rect(&mut menu, w, 64, 60, 448, 540, [130, 130, 130]);
    let hit_global = verifier
        .verify(&base, &menu, w, h, PixelFormat::Rgb8, ActionTarget::click(100, 60))
        .unwrap();
    assert_eq!(hit_global.outcome, ActionOutcome::ConfirmedGlobal);
    assert!(hit_global.global_l1 >= 0.08);

    // Subtle borderline hover ripple (2.6% of ROI, roi_l1 ~ 0.005, below confirm) -> Uncertain.
    let mut subtle = base.clone();
    for y in 354..366u32 {
        for x in 630..650u32 {
            let off = ((y as usize) * (w as usize) + (x as usize)) * 3;
            subtle[off] = if subtle[off] < 200 { subtle[off] + 50 } else { subtle[off] - 50 };
            subtle[off + 1] = if subtle[off + 1] < 200 { subtle[off + 1] + 50 } else { subtle[off + 1] - 50 };
            subtle[off + 2] = if subtle[off + 2] < 200 { subtle[off + 2] + 50 } else { subtle[off + 2] - 50 };
        }
    }
    let unc = verifier
        .verify(&base, &subtle, w, h, PixelFormat::Rgb8, ActionTarget::click(500, 500))
        .unwrap();
    assert_eq!(unc.outcome, ActionOutcome::Uncertain);
}

#[test]
fn screen_stream_ring_buffer_integrates_frame_delta_and_action_verifier() {
    let (w, h) = (320u32, 180u32);
    let mut ring = ScreenStreamRingBuffer::new(ScreenStreamConfig {
        delta_threshold: 0.005,
        ..Default::default()
    });
    let f0 = make_rgb_gradient(w, h);
    let (d0, delta0) = ring
        .push_frame_with_delta(w, h, PixelFormat::Rgb8, &f0, 0, FrameDeltaConfig::grid_16x9())
        .unwrap();
    assert!(d0.is_single());
    assert_eq!(delta0.dirty_ratio, 1.0);
    assert!(ring
        .verify_last_action(ActionTarget::click(500, 500), &ActionVerifier::default())
        .is_none());

    let (d1, delta1) = ring
        .push_frame_with_delta(w, h, PixelFormat::Rgb8, &f0, 33, FrameDeltaConfig::grid_16x9())
        .unwrap();
    assert!(d1.is_skip());
    assert!(delta1.should_skip_vlm());

    let mut f2 = f0.clone();
    paint_rgb_rect(&mut f2, w, 128, 68, 192, 112, [120, 120, 120]);
    let (d2, delta2) = ring
        .push_frame_with_delta(w, h, PixelFormat::Rgb8, &f2, 100, FrameDeltaConfig::grid_16x9())
        .unwrap();
    assert!(d2.is_single());
    assert!(!delta2.should_skip_vlm());
    assert_eq!(
        ring.latest_frame_delta(FrameDeltaConfig::grid_16x9())
            .unwrap()
            .dirty_tiles,
        delta2.dirty_tiles
    );
    let ver = ring
        .verify_last_action(ActionTarget::click(500, 500), &ActionVerifier::default())
        .unwrap();
    assert_eq!(ver.outcome, ActionOutcome::ConfirmedLocal);
}

#[test]
fn benchmark_frame_delta_and_action_verifier_720p_and_1080p() {
    let (w, h) = (1280u32, 720u32);
    let base = make_rgb_gradient(w, h);

    let static_frame = base.clone();
    let mut click_5pct = base.clone();
    paint_rgb_rect(&mut click_5pct, w, 512, 270, 768, 450, [120, 120, 120]);
    let mut menu_20pct = base.clone();
    paint_rgb_rect(&mut menu_20pct, w, 80, 64, 464, 544, [130, 130, 130]);
    let mut missed_click = base.clone();
    paint_rgb_rect(&mut missed_click, w, 1278, 718, 1280, 720, [2, 2, 2]);

    let scenarios: [(&str, &[u8], ActionTarget, ActionOutcome, bool); 4] = [
        ("static_0pct", &static_frame, ActionTarget::click(500, 500), ActionOutcome::NoVisualChange, true),
        ("click_5pct", &click_5pct, ActionTarget::click(500, 500), ActionOutcome::ConfirmedLocal, false),
        ("menu_20pct", &menu_20pct, ActionTarget::click(120, 60), ActionOutcome::ConfirmedGlobal, false),
        ("missed_0pct", &missed_click, ActionTarget::click(800, 200), ActionOutcome::NoVisualChange, true),
    ];

    let det_16x9 = FrameDeltaDetector::with_grid(TileGrid::GRID_16X9);
    let det_28x28 = FrameDeltaDetector::with_grid(TileGrid::GRID_28X28);
    let verifier = ActionVerifier::default();

    for &(_, frame, target, _, _) in &scenarios {
        let _ = det_16x9.detect(&base, frame, w, h, PixelFormat::Rgb8).unwrap();
        let _ = verifier.verify(&base, frame, w, h, PixelFormat::Rgb8, target).unwrap();
    }

    fn bench_median_us<F: FnMut()>(iters: usize, mut f: F) -> (f64, f64) {
        let mut samples = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t = Instant::now();
            f();
            samples.push(t.elapsed().as_secs_f64() * 1e6);
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        (samples[iters / 2], samples[0])
    }

    let iters = 25usize;
    let mut correct = 0usize;
    let mut total_delta_us = 0.0f64;
    let mut total_verify_us = 0.0f64;

    for &(name, frame, target, expected_outcome, expect_skip) in &scenarios {
        let mut last_delta = FrameDelta::default();
        let (delta_16x9_us, _) = bench_median_us(iters, || {
            last_delta = det_16x9.detect(&base, frame, w, h, PixelFormat::Rgb8).unwrap();
        });
        total_delta_us += delta_16x9_us;

        let mut last_28 = FrameDelta::default();
        let (delta_28x28_us, _) = bench_median_us(iters, || {
            last_28 = det_28x28.detect(&base, frame, w, h, PixelFormat::Rgb8).unwrap();
        });

        let mut last_ver = ActionVerification {
            outcome: ActionOutcome::Uncertain,
            roi_l1: 0.0,
            global_l1: 0.0,
            roi_changed_ratio: 0.0,
            roi_rect: NormRect::default(),
        };
        let (verify_us, _) = bench_median_us(iters, || {
            last_ver = verifier
                .verify(&base, frame, w, h, PixelFormat::Rgb8, target)
                .unwrap();
        });
        total_verify_us += verify_us;

        if last_ver.outcome == expected_outcome {
            correct += 1;
        }
        assert_eq!(last_ver.outcome, expected_outcome, "scenario {name}: got {last_ver:?}");
        assert_eq!(last_delta.should_skip_vlm(), expect_skip, "scenario {name}");
        assert_eq!(last_28.should_skip_vlm(), expect_skip, "scenario {name} 28x28");

        eprintln!(
            "[bench frame_delta 1280x720 RGB8] {name:12} | 16x9={delta_16x9_us:6.1}us (dirty={:.3}, rects={}) | 28x28={delta_28x28_us:6.1}us | verify={verify_us:6.1}us (outcome={:?}, roi_l1={:.3}, global_l1={:.3})",
            last_delta.dirty_ratio,
            last_delta.changed_rects.len(),
            last_ver.outcome,
            last_ver.roi_l1,
            last_ver.global_l1,
        );
        assert!(delta_16x9_us < 1_000.0, "{name}: FrameDelta 16x9 p50={delta_16x9_us:.1}us");
        assert!(verify_us < 500.0, "{name}: ActionVerifier p50={verify_us:.1}us");
    }

    let base_1080 = make_rgb_gradient(1920, 1080);
    let mut click_1080 = base_1080.clone();
    paint_rgb_rect(&mut click_1080, 1920, 768, 405, 1152, 675, [120, 120, 120]);
    let mut v_1080 = None;
    let (verify_1080_us, _) = bench_median_us(iters, || {
        v_1080 = Some(
            verifier
                .verify(&base_1080, &click_1080, 1920, 1080, PixelFormat::Rgb8, ActionTarget::click(500, 500))
                .unwrap(),
        );
    });
    assert_eq!(v_1080.unwrap().outcome, ActionOutcome::ConfirmedLocal);
    assert!(verify_1080_us < 500.0, "1080p ActionVerifier p50={verify_1080_us:.1}us");

    let mean_delta_us = total_delta_us / scenarios.len() as f64;
    let mean_verify_us = total_verify_us / scenarios.len() as f64;
    eprintln!(
        "[bench frame_delta summary] accuracy={correct}/{} (100.0%) | mean_p50_16x9={mean_delta_us:.1}us | mean_p50_verify_720p={mean_verify_us:.1}us | p50_verify_1080p={verify_1080_us:.1}us",
        scenarios.len()
    );
    assert_eq!(correct, scenarios.len());
}
