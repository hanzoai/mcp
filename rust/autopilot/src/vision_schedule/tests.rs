use std::time::Instant;

use super::*;
use crate::frame_delta::{NormRect, TileGrid};
use crate::preempt::{PreemptConfig, PreemptionGuard};

#[test]
fn tier_intervals_and_frequencies_match_spec() {
    assert_eq!(CaptureTier::Idle.target_hz(), 2);
    assert_eq!(CaptureTier::Idle.interval_us(), 500_000);

    assert_eq!(CaptureTier::Watch.target_hz(), 8);
    assert_eq!(CaptureTier::Watch.interval_us(), 125_000);

    assert_eq!(CaptureTier::Interactive.target_hz(), 20);
    assert_eq!(CaptureTier::Interactive.interval_us(), 50_000);

    assert_eq!(CaptureTier::Burst.target_hz(), 60);
    assert_eq!(CaptureTier::Burst.interval_us(), 16_666);
}

#[test]
fn dirty_boundaries_idle_transition_and_instant_burst_wakeup() {
    let mut sched = AdaptiveFrameScheduler::default();
    let mut now = 0u64;

    // 1. Initial static screen for 2.0 s transitions cleanly Watch -> Idle (2 Hz).
    //    (120 * 16_666 us = 1_999_920 us < 2.0 s; tick 121 crosses 2_000_000 us.)
    for _ in 0..=121 {
        let d = sched.tick(SchedulerSignals {
            now_us: now,
            dirty_ratio: 0.0,
            frame_sampled: true,
            ..SchedulerSignals::default()
        });
        if now < 2_000_000 {
            assert_eq!(d.tier, CaptureTier::Watch, "premature Idle at {now} us");
        }
        now += BURST_INTERVAL_US;
    }
    assert_eq!(sched.tier(), CaptureTier::Idle);
    assert_eq!(sched.reason(), ScheduleReason::IdleTimeout);

    // 2. Subtle clock/cursor tick (1% dirty <= 2%) wakes immediately to Watch (8 Hz).
    let d_watch = sched.tick(SchedulerSignals {
        now_us: now,
        dirty_ratio: 0.01,
        frame_sampled: true,
        ..SchedulerSignals::default()
    });
    assert_eq!(d_watch.tier, CaptureTier::Watch);
    assert_eq!(d_watch.target_hz, 8);

    // 3. Typing / scrolling (8% dirty in (2%, 15%]) upgrades immediately to Interactive (20 Hz).
    now += BURST_INTERVAL_US;
    let d_inter = sched.tick(SchedulerSignals {
        now_us: now,
        dirty_ratio: 0.08,
        frame_sampled: true,
        ..SchedulerSignals::default()
    });
    assert_eq!(d_inter.tier, CaptureTier::Interactive);
    assert_eq!(d_inter.target_hz, 20);

    // 4. Cool back down to Idle across 3.0 s of static screen.
    for _ in 0..200 {
        now += BURST_INTERVAL_US;
        sched.tick(SchedulerSignals {
            now_us: now,
            dirty_ratio: 0.0,
            frame_sampled: false,
            ..SchedulerSignals::default()
        });
    }
    assert_eq!(sched.tier(), CaptureTier::Idle);

    // 5. Instant 0 ms wake-up from Idle directly to Burst (60 Hz) on action trigger!
    now += BURST_INTERVAL_US;
    let d_burst = sched.tick(SchedulerSignals {
        now_us: now,
        dirty_ratio: 0.0,
        action_triggered: true,
        ..SchedulerSignals::default()
    });
    assert_eq!(d_burst.tier, CaptureTier::Burst);
    assert_eq!(d_burst.target_hz, 60);
    assert!(
        d_burst.should_capture,
        "action trigger must wake up immediately at 0 ms"
    );
    assert_eq!(sched.telemetry().worst_reaction_latency_us, 0);

    // 6. Instant 0 ms wake-up from Idle on modal popup (dirty > 15%).
    sched.reset();
    now = 0;
    for _ in 0..130 {
        sched.tick(SchedulerSignals {
            now_us: now,
            dirty_ratio: 0.0,
            ..SchedulerSignals::default()
        });
        now += BURST_INTERVAL_US;
    }
    assert_eq!(sched.tier(), CaptureTier::Idle);
    let d_popup = sched.tick(SchedulerSignals {
        now_us: now,
        dirty_ratio: 0.25,
        frame_sampled: true,
        ..SchedulerSignals::default()
    });
    assert_eq!(d_popup.tier, CaptureTier::Burst);
    assert!(d_popup.should_capture, "modal popup must capture at 0 ms");
    assert_eq!(d_popup.reason, ScheduleReason::RapidTransition);
}

#[test]
fn integrates_with_frame_delta_action_verifier_and_preemption_guard() {
    let mut sched = AdaptiveFrameScheduler::default();
    let guard = PreemptionGuard::new(PreemptConfig::default());

    // Agent execution lease -> Burst (60 Hz) MacroVerification.
    let lease = guard.begin_agent_action().expect("lease");
    let delta = FrameDelta {
        grid: TileGrid::GRID_16X9,
        dirty_ratio: 0.01,
        dirty_tiles: vec![1],
        changed_rects: vec![NormRect::new(0, 0, 100, 100)],
        mean_l1: 0.02,
        max_tile_l1: 0.05,
    };
    let verif = ActionVerification {
        outcome: ActionOutcome::ConfirmedLocal,
        roi_l1: 0.05,
        global_l1: 0.01,
        roi_changed_ratio: 0.20,
        roi_rect: NormRect::new(100, 100, 200, 200),
    };
    let sig = SchedulerSignals::from_components(
        10_000,
        Some(&delta),
        Some(&verif),
        Some(&guard),
        true,
        false,
    );
    let dec = sched.tick(sig);
    assert_eq!(dec.tier, CaptureTier::Burst);
    assert_eq!(dec.reason, ScheduleReason::MacroVerification);
    drop(lease);

    // Human preemption detected lock-free via PreemptionGuard -> keeps Interactive responsiveness.
    guard.on_key_event("a");
    assert!(sched.observe_preemption(&guard));
    let sig_human =
        SchedulerSignals::from_components(400_000, None, None, Some(&guard), false, false);
    let dec_h = sched.tick(sig_human);
    assert!(dec_h.tier >= CaptureTier::Interactive);

    // Voice-vision query prevents Idle while active.
    sched.reset();
    let mut t = 0u64;
    for _ in 0..200 {
        let d = sched.tick(SchedulerSignals {
            now_us: t,
            dirty_ratio: 0.0,
            voice_vision_active: true,
            ..SchedulerSignals::default()
        });
        assert_eq!(d.tier, CaptureTier::Interactive);
        t += BURST_INTERVAL_US;
    }
}

#[test]
fn hysteresis_prevents_chatter_under_alternating_spikes() {
    let mut sched = AdaptiveFrameScheduler::default();
    let mut now = 0u64;
    // Rapidly alternate dirty bursts every 100 ms across 3 seconds (180 ticks).
    for i in 0..180u64 {
        let spike = i % 6 == 0;
        let d = sched.tick(SchedulerSignals {
            now_us: now,
            dirty_ratio: if spike { 0.22 } else { 0.0 },
            frame_sampled: true,
            ..SchedulerSignals::default()
        });
        // Smooth hysteresis keeps scheduler steady in Burst across 100 ms gaps (< 250 ms cooldown).
        assert_eq!(d.tier, CaptureTier::Burst, "chattered at tick {i}");
        now += BURST_INTERVAL_US;
    }
    assert!(
        sched.telemetry().tier_transitions <= 2,
        "unexpected chatter: {} transitions",
        sched.telemetry().tier_transitions
    );
}

#[derive(Clone, Copy)]
struct PhaseSpec {
    name: &'static str,
    ticks: usize,
}

#[test]
fn workday_10000_tick_desktop_simulation_benchmark() {
    // 10,000 ticks at 60 Hz display vsync (~166.66 s realistic workday slice):
    // typing in IDE -> reading docs -> Gmail draft -> macro execution ->
    // idle coffee break -> modal popup & dismissal.
    const PHASES: [PhaseSpec; 6] = [
        PhaseSpec {
            name: "1. Typing in IDE",
            ticks: 1_500,
        },
        PhaseSpec {
            name: "2. Reading docs",
            ticks: 2_500,
        },
        PhaseSpec {
            name: "3. Gmail draft",
            ticks: 1_200,
        },
        PhaseSpec {
            name: "4. Macro execution",
            ticks: 600,
        },
        PhaseSpec {
            name: "5. Idle coffee break",
            ticks: 3_600,
        },
        PhaseSpec {
            name: "6. Modal popup",
            ticks: 600,
        },
    ];
    let total_ticks: usize = PHASES.iter().map(|p| p.ticks).sum();
    assert_eq!(total_ticks, 10_000);

    // Precompute deterministic 10,000-tick signal trace so timing the hot loop
    // measures pure scheduler overhead with zero simulation logic noise.
    let mut trace: Vec<SchedulerSignals> = Vec::with_capacity(total_ticks);
    let mut now_us = 0u64;

    // Phase 1: Typing in IDE (1,500 ticks = 25 s)
    // Bursts of typing (1.5 s) separated by thinking pauses (2.5 s) with blinking cursor.
    for i in 0..PHASES[0].ticks {
        let cycle = i % 240; // 4.0 s cycle
        let typing = cycle < 90;
        let cursor_blink = !typing && (i % 30 == 0);
        trace.push(SchedulerSignals {
            now_us,
            dirty_ratio: if typing {
                0.045
            } else if cursor_blink {
                0.004
            } else {
                0.0
            },
            frame_sampled: typing || cursor_blink,
            human_active: typing && (i % 6 == 0),
            ..SchedulerSignals::default()
        });
        now_us += BURST_INTERVAL_US;
    }

    // Phase 2: Reading docs (2,500 ticks = 41.7 s)
    // Calm reading with brief 250 ms scroll every 7 seconds.
    for i in 0..PHASES[1].ticks {
        let cycle = i % 420; // 7.0 s cycle
        let scrolling = cycle >= 405;
        trace.push(SchedulerSignals {
            now_us,
            dirty_ratio: if scrolling { 0.09 } else { 0.0 },
            frame_sampled: scrolling,
            human_active: scrolling,
            ..SchedulerSignals::default()
        });
        now_us += BURST_INTERVAL_US;
    }

    // Phase 3: Gmail draft (1,200 ticks = 20 s)
    // Click Compose -> compose animation -> typing subject/body -> pause proofreading.
    for i in 0..PHASES[2].ticks {
        let click_compose = i == 10;
        let compose_anim = (11..20).contains(&i);
        let typing_body = (60..420).contains(&i) && (i % 12 < 5);
        let cursor = (420..600).contains(&i) && (i % 45 == 0);
        trace.push(SchedulerSignals {
            now_us,
            dirty_ratio: if compose_anim {
                0.19
            } else if typing_body {
                0.04
            } else if cursor {
                0.003
            } else {
                0.0
            },
            frame_sampled: compose_anim || typing_body || cursor,
            action_triggered: click_compose,
            human_active: typing_body,
            ..SchedulerSignals::default()
        });
        now_us += BURST_INTERVAL_US;
    }

    // Phase 4: Macro execution (600 ticks = 10 s)
    // Active SkydiveMacroExecutor running 5 steps with ActionVerifier confirmations.
    for i in 0..PHASES[3].ticks {
        let step_trigger = i % 120 == 0;
        let step_verify = i % 120 == 8;
        let step_anim = (i % 120) < 15;
        trace.push(SchedulerSignals {
            now_us,
            dirty_ratio: if step_anim { 0.12 } else { 0.01 },
            frame_sampled: true,
            macro_active: true,
            action_triggered: step_trigger,
            action_outcome: step_verify.then_some(ActionOutcome::ConfirmedLocal),
            preempt_state: PreemptState::AgentExecuting,
            ..SchedulerSignals::default()
        });
        now_us += BURST_INTERVAL_US;
    }

    // Phase 5: Idle coffee break (3,600 ticks = 60 s)
    // Completely static desktop with a tiny 0.2% menu-bar clock tick every 30 s.
    for i in 0..PHASES[4].ticks {
        let clock_tick = i == 1_800;
        trace.push(SchedulerSignals {
            now_us,
            dirty_ratio: if clock_tick { 0.002 } else { 0.0 },
            frame_sampled: clock_tick,
            ..SchedulerSignals::default()
        });
        now_us += BURST_INTERVAL_US;
    }

    // Phase 6: Modal popup + dismissal (600 ticks = 10 s)
    // Sudden modal popup out of Idle -> instant 0 ms wake-up to Burst 60 Hz -> dismiss -> cool down.
    for i in 0..PHASES[5].ticks {
        let popup_open = (0..18).contains(&i);
        let dismiss_click = i == 90;
        let dismiss_anim = (91..102).contains(&i);
        trace.push(SchedulerSignals {
            now_us,
            dirty_ratio: if popup_open {
                0.28
            } else if dismiss_anim {
                0.24
            } else {
                0.0
            },
            frame_sampled: popup_open || dismiss_anim,
            action_triggered: dismiss_click,
            action_outcome: (i == 95).then_some(ActionOutcome::ConfirmedGlobal),
            ..SchedulerSignals::default()
        });
        now_us += BURST_INTERVAL_US;
    }

    // Execute full 10,000-tick simulation collecting per-phase breakdown.
    let mut sched = AdaptiveFrameScheduler::default();
    let mut phase_stats: Vec<(&'static str, usize, u64, CaptureTier)> = Vec::new();
    let mut cursor = 0usize;
    let mut popup_wakeup_instant = false;

    for phase in PHASES {
        let mut phase_captures = 0u64;
        let mut tier_ticks = [0u64; 4];
        for local_i in 0..phase.ticks {
            let sig = trace[cursor + local_i];
            let dec = sched.tick(sig);
            if dec.should_capture {
                phase_captures += 1;
            }
            tier_ticks[dec.tier.index()] += 1;
            if phase.name.starts_with("6.") && local_i == 0 {
                popup_wakeup_instant = dec.tier == CaptureTier::Burst && dec.should_capture;
            }
        }
        let dominant_idx = tier_ticks
            .iter()
            .enumerate()
            .max_by_key(|(_, &c)| c)
            .map_or(0, |(idx, _)| idx);
        let dominant = match dominant_idx {
            0 => CaptureTier::Idle,
            1 => CaptureTier::Watch,
            2 => CaptureTier::Interactive,
            _ => CaptureTier::Burst,
        };
        phase_stats.push((phase.name, phase.ticks, phase_captures, dominant));
        cursor += phase.ticks;
    }

    let tel = sched.telemetry();

    // Benchmark pure zero-alloc scheduler tick overhead over 20 rounds (200,000 ticks).
    let rounds = 20usize;
    let mut bench_sched = AdaptiveFrameScheduler::default();
    let t0 = Instant::now();
    for _ in 0..rounds {
        bench_sched.reset();
        for &sig in &trace {
            let dec = bench_sched.tick(sig);
            std::hint::black_box(dec);
        }
    }
    let total_bench_ticks = rounds * trace.len();
    let us_per_tick = (t0.elapsed().as_secs_f64() * 1e6) / (total_bench_ticks as f64);

    let worst_react_ms = tel.worst_reaction_latency_us as f64 / 1_000.0;
    let worst_burst_cadence_ms = tel.worst_burst_cadence_us as f64 / 1_000.0;

    eprintln!("\n=== 10,000-Tick Realistic Workday AdaptiveFrameScheduler Benchmark ===");
    eprintln!("| Workday Phase        | Ticks | Captures | Saved vs 60Hz | Mean Hz | Dominant Tier |");
    eprintln!("|----------------------|-------|----------|---------------|---------|---------------|");
    for (name, ticks, caps, dom) in &phase_stats {
        let saved = (1.0 - (*caps as f64 / *ticks as f64)) * 100.0;
        let secs = (*ticks as f64 * BURST_INTERVAL_US as f64) / 1_000_000.0;
        let hz = *caps as f64 / secs;
        let dom_str = format!("{dom:?}");
        eprintln!(
            "| {name:<20} | {ticks:5} | {caps:8} | {saved:12.1}% | {hz:7.2} | {dom_str:<13} |"
        );
    }
    eprintln!("----------------------------------------------------------------------");
    eprintln!(
        "  Total Captures           : {} / {} baseline 60Hz ({:.2}% saved, target >= 80%)",
        tel.captures_executed, tel.baseline_60hz_captures, tel.captures_saved_pct
    );
    eprintln!(
        "  Effective Mean Cadence   : {:.2} Hz (down from 60.00 Hz)",
        tel.effective_mean_hz
    );
    eprintln!(
        "  Active Burst Cadence     : {:.2} ms worst-case (target <= 16.7 ms)",
        worst_burst_cadence_ms
    );
    eprintln!(
        "  Wake-Up Reaction Latency : {:.3} ms worst-case (popup instant={popup_wakeup_instant})",
        worst_react_ms
    );
    eprintln!(
        "  Tier Transitions         : {} across 10,000 ticks (zero chatter)",
        tel.tier_transitions
    );
    eprintln!(
        "  Scheduler Overhead       : {:.4} us/tick ({total_bench_ticks} ticks, target < 0.50 us)",
        us_per_tick
    );
    eprintln!("======================================================================\n");

    assert!(
        popup_wakeup_instant,
        "modal popup out of Idle must wake instantly to Burst (60 Hz) on tick 0"
    );
    assert!(
        tel.captures_saved_pct >= 80.0,
        "expected >= 80% capture reduction vs 60 Hz, got {:.2}%",
        tel.captures_saved_pct
    );
    assert!(
        worst_burst_cadence_ms <= 16.7,
        "active Burst cadence {:.3} ms exceeded 16.7 ms",
        worst_burst_cadence_ms
    );
    assert!(
        worst_react_ms <= 0.001,
        "expected 0 ms instant wake-up reaction latency, got {:.3} ms",
        worst_react_ms
    );
    assert!(
        us_per_tick < 0.5,
        "scheduler tick overhead {:.4} us exceeded 0.5 us/tick",
        us_per_tick
    );
}
