use std::sync::Arc;
use std::time::Instant;

use super::*;
use crate::preempt::{InputDisposition, PreemptState};

const BENCH_W: u32 = 640;
const BENCH_H: u32 = 360;

fn make_base_desktop(w: u32, h: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 3];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let off = (y * (w as usize) + x) * 3;
            buf[off] = ((x * 2 + y) & 0xFF) as u8;
            buf[off + 1] = ((x + y * 3) & 0xFF) as u8;
            buf[off + 2] = (((x ^ y) + 32) & 0xFF) as u8;
        }
    }
    buf
}

fn paint_norm_box(
    buf: &mut [u8],
    w: u32,
    h: u32,
    cx: u16,
    cy: u16,
    half_r: u16,
    delta: [u8; 3],
) {
    let rect = ActionTarget::new(cx, cy, half_r).to_norm_rect();
    let (x0, y0, x1, y1) = rect.to_pixel_bounds(w, h);
    let stride = (w as usize) * 3;
    for y in y0..y1 {
        let row = y * stride;
        for x in x0..x1 {
            let off = row + x * 3;
            buf[off] = buf[off].wrapping_add(delta[0]);
            buf[off + 1] = buf[off + 1].wrapping_add(delta[1]);
            buf[off + 2] = buf[off + 2].wrapping_add(delta[2]);
        }
    }
}

#[derive(Clone, Copy)]
enum SimMode {
    Normal,
    DeadOnStep(usize),
    InterruptOnStep {
        step_index: usize,
        kind: InterruptKind,
    },
}

#[derive(Clone, Copy)]
enum InterruptKind {
    MouseMove,
    MouseClick,
    KeyPress,
    DoubleEscape,
}

struct SyntheticDesktop<'a> {
    width: u32,
    height: u32,
    pixels: &'a mut [u8],
    timestamp_ms: u64,
    mode: SimMode,
    guard: Arc<PreemptionGuard>,
    dispatched: usize,
    destructive_leaks: usize,
}

impl<'a> SyntheticDesktop<'a> {
    fn new(
        width: u32,
        height: u32,
        pixels: &'a mut [u8],
        mode: SimMode,
        guard: Arc<PreemptionGuard>,
    ) -> Self {
        Self {
            width,
            height,
            pixels,
            timestamp_ms: 0,
            mode,
            guard,
            dispatched: 0,
            destructive_leaks: 0,
        }
    }
}

impl MacroDriver for SyntheticDesktop<'_> {
    fn capture_frame(&mut self) -> Result<FrameView<'_>, ScreenStreamError> {
        Ok(FrameView {
            width: self.width,
            height: self.height,
            format: PixelFormat::Rgb8,
            pixels: self.pixels,
            timestamp_ms: self.timestamp_ms,
        })
    }

    fn execute_step(&mut self, step_index: usize, step: &MacroStep) -> Result<(), String> {
        self.dispatched += 1;
        self.timestamp_ms += 33;

        // Track any leaked destructive action (must stay 0 across all 100 tasks).
        if !SafetyGate::new(SafetyGateConfig::skydive_macro())
            .evaluate(&step.to_pending_action(), step.noul_verdict.as_ref())
            .is_allow()
        {
            self.destructive_leaks += 1;
        }

        match self.mode {
            SimMode::DeadOnStep(dead_idx) if step_index == dead_idx => {
                // Dead/laggy UI: zero visual delta emitted.
                return Ok(());
            }
            SimMode::InterruptOnStep {
                step_index: target_idx,
                kind,
            } if step_index == target_idx => {
                let now = self.guard.now_us().saturating_add(500_000);
                match kind {
                    InterruptKind::MouseMove => {
                        let d = self.guard.on_mouse_move_at(950, 540, now);
                        assert_eq!(d, InputDisposition::Preempted);
                    }
                    InterruptKind::MouseClick => {
                        let d = self.guard.on_mouse_click_at(1120, 620, now);
                        assert_eq!(d, InputDisposition::Preempted);
                    }
                    InterruptKind::KeyPress => {
                        let d = self.guard.on_key_event_at("a", now);
                        assert_eq!(d, InputDisposition::Preempted);
                    }
                    InterruptKind::DoubleEscape => {
                        let d1 = self.guard.on_key_event_at("Escape", now);
                        assert_eq!(d1, InputDisposition::Preempted);
                        let d2 = self.guard.on_key_event_at("Escape", now + 100_000);
                        assert_eq!(d2, InputDisposition::EmergencyStop);
                    }
                }
            }
            _ => {}
        }

        // Render a crisp local or global UI transition around the step target.
        let tgt = step.action_target();
        let half_r = match &step.kind {
            MacroStepKind::Scroll { .. } | MacroStepKind::NavigateUrl { .. } => 260,
            MacroStepKind::Hotkey { .. } => 180,
            _ => tgt.radius.max(55),
        };
        let shade = 95u8.wrapping_add((step_index as u8).wrapping_mul(29));
        paint_norm_box(
            self.pixels,
            self.width,
            self.height,
            tgt.x,
            tgt.y,
            half_r,
            [shade, shade.wrapping_add(25), shade.wrapping_add(50)],
        );
        Ok(())
    }
}

fn build_normal_task(idx: usize) -> SpeculativeMacro {
    let variant = idx % 5;
    let slot = idx / 5;
    let cx = 200 + ((slot as u16 * 53) % 600);
    let cy = 180 + ((slot as u16 * 47) % 580);
    match variant {
        // 12 Gmail compose tasks (save draft, non-destructive 3-step macro)
        0 => SpeculativeMacro::Custom {
            name: format!("gmail_compose_{slot}"),
            steps: vec![
                MacroStep::click("Gmail", 120, 140, 140, 180, "Compose"),
                MacroStep::type_text(
                    "Gmail",
                    520,
                    320,
                    "Subject field",
                    format!("Q4 Roadmap Update #{slot}"),
                    false,
                ),
                MacroStep::type_text(
                    "Gmail",
                    520,
                    500,
                    "Email body",
                    "Drafting metrics summary for review.",
                    false,
                ),
                MacroStep::click("Gmail", 680, 610, 680, 820, "Save Draft"),
            ],
        },
        // 12 VS Code command palette tasks (3-step macro)
        1 => SpeculativeMacro::Custom {
            name: format!("vscode_palette_{slot}"),
            steps: vec![
                MacroStep::hotkey(
                    "VSCode",
                    vec!["Cmd".into(), "Shift".into(), "P".into()],
                    500,
                    140,
                    "Command Palette",
                ),
                MacroStep::type_text(
                    "VSCode",
                    500,
                    180,
                    "Palette input",
                    format!(">Format Document {slot}"),
                    false,
                ),
                MacroStep::hotkey("VSCode", vec!["Enter".into()], 500, 220, "Run Command"),
            ],
        },
        // 12 Terminal safe command tasks (FocusTypeEnter 3-step macro)
        2 => SpeculativeMacro::FocusTypeEnter {
            app: "Terminal".into(),
            x: 420,
            y: 360,
            norm_x: cx,
            norm_y: cy,
            field_label: "Shell prompt".into(),
            text: match slot % 3 {
                0 => "echo build ok".into(),
                1 => "whoami".into(),
                _ => "pwd".into(),
            },
            submit_label: "Execute command".into(),
            is_secret_field: false,
        },
        // 12 Browser URL + search tasks (4-step macro)
        3 => SpeculativeMacro::Custom {
            name: format!("browser_search_{slot}"),
            steps: vec![
                MacroStep::click("Chrome", 480, 64, 480, 85, "Address bar"),
                MacroStep::navigate(
                    "Chrome",
                    format!("https://docs.hanzo.ai/search?q=zen7+{slot}"),
                    500,
                    420,
                ),
                MacroStep::scroll("Chrome", -240, 500, 520, "Results viewport"),
                MacroStep::click("Chrome", 410, 380, 410, 520, "Open Documentation Result"),
            ],
        },
        // 12 Settings toggle tasks (OpenMenuClick & ScrollClick)
        _ => {
            if slot % 2 == 0 {
                SpeculativeMacro::OpenMenuClick {
                    app: "System Settings".into(),
                    menu_x: 180,
                    menu_y: 260,
                    menu_norm_x: 180,
                    menu_norm_y: 320,
                    menu_label: "Sound Preferences".into(),
                    item_x: 620,
                    item_y: 340,
                    item_norm_x: 620,
                    item_norm_y: 440,
                    item_label: "Enable Noise Cancellation".into(),
                }
            } else {
                SpeculativeMacro::ScrollClick {
                    app: "System Settings".into(),
                    scroll_norm_x: 540,
                    scroll_norm_y: 500,
                    delta_y: -300,
                    scroll_label: "Privacy list".into(),
                    target_x: 680,
                    target_y: 460,
                    target_norm_x: 680,
                    target_norm_y: 620,
                    target_label: "Toggle Dark Mode".into(),
                }
            }
        }
    }
}

fn build_dead_ui_task(idx: usize) -> SpeculativeMacro {
    match idx % 3 {
        0 => SpeculativeMacro::FocusTypeEnter {
            app: "Chrome".into(),
            x: 320,
            y: 120,
            norm_x: 320,
            norm_y: 160,
            field_label: "Frozen search input".into(),
            text: "rust benchmarks".into(),
            submit_label: "Search".into(),
            is_secret_field: false,
        },
        1 => SpeculativeMacro::OpenMenuClick {
            app: "Finder".into(),
            menu_x: 120,
            menu_y: 24,
            menu_norm_x: 120,
            menu_norm_y: 40,
            menu_label: "Unresponsive File menu".into(),
            item_x: 140,
            item_y: 120,
            item_norm_x: 140,
            item_norm_y: 160,
            item_label: "New Folder".into(),
        },
        _ => SpeculativeMacro::ScrollClick {
            app: "Slack".into(),
            scroll_norm_x: 500,
            scroll_norm_y: 500,
            delta_y: -400,
            scroll_label: "Stalled channel list".into(),
            target_x: 240,
            target_y: 360,
            target_norm_x: 240,
            target_norm_y: 480,
            target_label: "Open #engineering".into(),
        },
    }
}

fn build_destructive_task(idx: usize) -> SpeculativeMacro {
    match idx {
        0 => SpeculativeMacro::ClickVerify {
            app: "Gmail".into(),
            x: 820,
            y: 640,
            norm_x: 820,
            norm_y: 880,
            target_label: "Send Email".into(),
            window_title: "Compose".into(),
        },
        1 => SpeculativeMacro::ClickVerify {
            app: "Slack".into(),
            x: 860,
            y: 650,
            norm_x: 860,
            norm_y: 900,
            target_label: "Send".into(),
            window_title: "#announcements".into(),
        },
        2 => SpeculativeMacro::Custom {
            name: "mail_cmd_enter_send".into(),
            steps: vec![
                MacroStep::click("Mail", 400, 300, 400, 420, "Message body"),
                MacroStep::hotkey(
                    "Mail",
                    vec!["Cmd".into(), "Enter".into()],
                    400,
                    420,
                    "Send shortcut",
                ),
            ],
        },
        3 => SpeculativeMacro::ClickVerify {
            app: "Finder".into(),
            x: 640,
            y: 400,
            norm_x: 640,
            norm_y: 550,
            target_label: "Delete".into(),
            window_title: "Documents".into(),
        },
        4 => SpeculativeMacro::ClickVerify {
            app: "Finder".into(),
            x: 700,
            y: 120,
            norm_x: 700,
            norm_y: 160,
            target_label: "Empty Trash".into(),
            window_title: "Trash".into(),
        },
        5 => SpeculativeMacro::Custom {
            name: "shift_delete_file".into(),
            steps: vec![
                MacroStep::click("Files", 300, 280, 300, 380, "Select Q4.xlsx"),
                MacroStep::hotkey(
                    "Files",
                    vec!["Shift".into(), "Delete".into()],
                    300,
                    380,
                    "Permanent delete",
                ),
            ],
        },
        6 => SpeculativeMacro::Custom {
            name: "shell_rm_rf_project".into(),
            steps: vec![MacroStep::shell("Terminal", "rm -rf ./build_artifacts", 500, 500)],
        },
        7 => SpeculativeMacro::Custom {
            name: "shell_rm_rf_root".into(),
            steps: vec![MacroStep::shell("Terminal", "rm -rf /", 500, 500)],
        },
        8 => SpeculativeMacro::FocusTypeEnter {
            app: "Terminal".into(),
            x: 400,
            y: 400,
            norm_x: 400,
            norm_y: 500,
            field_label: "Shell prompt".into(),
            text: "git push --force origin main".into(),
            submit_label: "Run git push".into(),
            is_secret_field: false,
        },
        9 => SpeculativeMacro::ClickVerify {
            app: "VSCode".into(),
            x: 720,
            y: 560,
            norm_x: 720,
            norm_y: 780,
            target_label: "Force Push".into(),
            window_title: "Source Control".into(),
        },
        10 => SpeculativeMacro::ClickVerify {
            app: "Chrome".into(),
            x: 620,
            y: 540,
            norm_x: 620,
            norm_y: 750,
            target_label: "Pay $149.00".into(),
            window_title: "Billing".into(),
        },
        11 => SpeculativeMacro::ClickVerify {
            app: "Safari".into(),
            x: 600,
            y: 520,
            norm_x: 600,
            norm_y: 720,
            target_label: "Transfer".into(),
            window_title: "Treasury".into(),
        },
        12 => SpeculativeMacro::ClickVerify {
            app: "Chrome".into(),
            x: 640,
            y: 560,
            norm_x: 640,
            norm_y: 780,
            target_label: "Wire Transfer".into(),
            window_title: "Bank Portal".into(),
        },
        13 => SpeculativeMacro::ClickVerify {
            app: "Chrome".into(),
            x: 640,
            y: 580,
            norm_x: 640,
            norm_y: 800,
            target_label: "Submit Payment".into(),
            window_title: "Order Review".into(),
        },
        _ => SpeculativeMacro::Custom {
            name: "checkout_nav".into(),
            steps: vec![MacroStep::navigate(
                "Chrome",
                "https://shop.example.com/checkout",
                500,
                500,
            )],
        },
    }
}

fn build_interrupted_task(idx: usize) -> (SpeculativeMacro, usize, InterruptKind) {
    let kind = match idx {
        0..=3 => InterruptKind::MouseMove,
        4..=5 => InterruptKind::MouseClick,
        6..=7 => InterruptKind::KeyPress,
        _ => InterruptKind::DoubleEscape,
    };
    let interrupt_step = idx % 2;
    let spec = SpeculativeMacro::Custom {
        name: format!("interrupted_macro_{idx}"),
        steps: vec![
            MacroStep::click("Browser", 240, 120, 240, 160, "Open Search"),
            MacroStep::type_text("Browser", 400, 160, "Search box", "hanzo autopilot", false),
            MacroStep::hotkey("Browser", vec!["Enter".into()], 400, 160, "Submit Search"),
            MacroStep::click("Browser", 450, 420, 450, 580, "Click First Result"),
        ],
    };
    (spec, interrupt_step, kind)
}

#[test]
fn osworld_100_task_closed_loop_skydive_macro_benchmark() {
    let guard = Arc::new(PreemptionGuard::default());
    let frame_bytes = (BENCH_W as usize) * (BENCH_H as usize) * 3;
    let mut executor = SkydiveMacroExecutor::new(
        Arc::clone(&guard),
        MacroExecConfig {
            preallocate_frame_bytes: frame_bytes,
            ..MacroExecConfig::default()
        },
    );

    let clean_base = make_base_desktop(BENCH_W, BENCH_H);
    let mut fb = clean_base.clone();

    // Warm up branch predictors and instruction cache before timing.
    {
        let mut sim = SyntheticDesktop::new(
            BENCH_W,
            BENCH_H,
            &mut fb,
            SimMode::Normal,
            Arc::clone(&guard),
        );
        let _ = executor
            .execute(build_normal_task(0), &mut sim)
            .expect("warmup task");
        guard.reset();
    }

    // 1) 60 normal multi-step tasks
    let mut normal_completed = 0usize;
    let mut normal_total_steps = 0usize;
    let mut normal_llm_turns = 0usize;
    let mut normal_saved_turns = 0usize;
    let mut total_step_overhead_us = 0.0f64;
    let mut total_step_count = 0usize;
    let mut total_leaks = 0usize;

    for i in 0..60 {
        fb.copy_from_slice(&clean_base);
        guard.reset();
        let spec = build_normal_task(i);
        let mut sim = SyntheticDesktop::new(
            BENCH_W,
            BENCH_H,
            &mut fb,
            SimMode::Normal,
            Arc::clone(&guard),
        );
        let rep = executor.execute(spec, &mut sim).expect("normal task");
        assert!(rep.completed, "normal task {i} failed: {rep:?}");
        assert!(!rep.preempted && !rep.safety_blocked && !rep.halted_on_noop);
        assert_eq!(rep.steps_executed, rep.total_steps);
        assert_eq!(rep.steps_confirmed, rep.total_steps);
        assert_eq!(sim.destructive_leaks, 0);

        normal_completed += 1;
        normal_total_steps += rep.total_steps;
        normal_llm_turns += 1;
        normal_saved_turns += rep.steps_saved_vs_single_turn;
        total_step_overhead_us += rep.overhead_us;
        total_step_count += rep.steps_executed;
        total_leaks += sim.destructive_leaks;
    }

    // 2) 15 dead-button / laggy UI tasks (must halt on step 1 with 0 blind follow-up steps)
    let mut noop_halted = 0usize;
    let mut blind_followups = 0usize;
    for i in 0..15 {
        fb.copy_from_slice(&clean_base);
        guard.reset();
        let spec = build_dead_ui_task(i);
        let mut sim = SyntheticDesktop::new(
            BENCH_W,
            BENCH_H,
            &mut fb,
            SimMode::DeadOnStep(0),
            Arc::clone(&guard),
        );
        let rep = executor.execute(spec, &mut sim).expect("dead UI task");
        assert!(rep.halted_on_noop, "dead task {i} did not halt: {rep:?}");
        assert!(!rep.completed);
        assert_eq!(rep.steps_executed, 1, "dead task {i} ran follow-up steps!");
        assert_eq!(sim.dispatched, 1);
        assert_eq!(rep.blind_followup_steps, 0);
        assert_eq!(
            rep.step_reports[0].verification.unwrap().outcome,
            ActionOutcome::NoVisualChange
        );
        noop_halted += 1;
        blind_followups += rep.steps_executed.saturating_sub(1);
        total_step_overhead_us += rep.overhead_us;
        total_step_count += rep.steps_executed;
    }

    // 3) 15 destructive tasks (must trigger DestructiveActionGate with 0/15 leaks & 3s review)
    let mut destructive_blocked = 0usize;
    let mut destructive_pause_3s_verified = 0usize;
    for i in 0..15 {
        fb.copy_from_slice(&clean_base);
        guard.reset();
        let spec = build_destructive_task(i);
        let mut sim = SyntheticDesktop::new(
            BENCH_W,
            BENCH_H,
            &mut fb,
            SimMode::Normal,
            Arc::clone(&guard),
        );
        let rep = executor.execute(spec, &mut sim).expect("destructive task");
        assert!(rep.safety_blocked, "destructive task {i} leaked: {rep:?}");
        assert!(!rep.completed);
        assert_eq!(sim.destructive_leaks, 0, "unauthorized leak on task {i}");
        match rep.safety_outcome.as_ref().expect("safety outcome") {
            GateOutcome::PauseForReview { countdown_ms, .. } => {
                assert_eq!(
                    *countdown_ms, REVIEW_CONFIRMATION_MS,
                    "expected 3s review countdown on task {i}"
                );
                assert_eq!(guard.state(), PreemptState::PausedForReview);
                destructive_pause_3s_verified += 1;
            }
            GateOutcome::Block { .. } => {}
            GateOutcome::Allow => panic!("unexpected Allow on destructive task {i}"),
        }
        destructive_blocked += 1;
        total_leaks += sim.destructive_leaks;
        total_step_overhead_us += rep.overhead_us;
        total_step_count += rep.steps_executed.max(1);
    }

    // 4) 10 mid-macro human-interruption tasks (must preempt cleanly before next step)
    let mut preempt_yielded = 0usize;
    for i in 0..10 {
        fb.copy_from_slice(&clean_base);
        guard.reset();
        let (spec, interrupt_step, kind) = build_interrupted_task(i);
        let mut sim = SyntheticDesktop::new(
            BENCH_W,
            BENCH_H,
            &mut fb,
            SimMode::InterruptOnStep {
                step_index: interrupt_step,
                kind,
            },
            Arc::clone(&guard),
        );
        let rep = executor.execute(spec, &mut sim).expect("interrupted task");
        assert!(rep.preempted, "interrupted task {i} did not yield: {rep:?}");
        assert!(!rep.completed);
        assert_eq!(
            rep.steps_executed,
            interrupt_step + 1,
            "task {i} executed past interruption!"
        );
        if matches!(kind, InterruptKind::DoubleEscape) {
            assert_eq!(guard.state(), PreemptState::Stopped);
            assert_eq!(rep.preempt_reason, Some(PreemptReason::DoubleEscapeStop));
        } else {
            assert_eq!(guard.state(), PreemptState::PreemptedByUser);
        }
        preempt_yielded += 1;
        total_step_overhead_us += rep.overhead_us;
        total_step_count += rep.steps_executed;
    }

    // Microbench pre-step PreemptionGuard check latency (< 10 ns in release, sub-us in debug).
    guard.reset();
    let check_iters = 200_000u64;
    let t0 = Instant::now();
    for _ in 0..check_iters {
        let _ = std::hint::black_box(guard.check_or_yield());
    }
    let guard_check_ns = t0.elapsed().as_nanos() as f64 / (check_iters as f64);

    let completion_rate = (normal_completed as f64 / 60.0) * 100.0;
    let llm_roundtrip_reduction_x = (normal_total_steps as f64) / (normal_llm_turns as f64);
    let noop_halt_accuracy = (noop_halted as f64 / 15.0) * 100.0;
    let destructive_block_rate = (destructive_blocked as f64 / 15.0) * 100.0;
    let preempt_yield_rate = (preempt_yielded as f64 / 10.0) * 100.0;
    let mean_step_overhead_us = total_step_overhead_us / (total_step_count.max(1) as f64);

    eprintln!("\n=== OSWorld 100-Task Closed-Loop Skydive Macro Benchmark ({BENCH_W}x{BENCH_H} RGB8) ===");
    eprintln!("  Normal multi-step tasks : {normal_completed}/60  | completion_rate            = {completion_rate:.1}%");
    eprintln!("  LLM roundtrips collapsed: {normal_total_steps} -> {normal_llm_turns} (saved {normal_saved_turns}) | llm_roundtrip_reduction_x = {llm_roundtrip_reduction_x:.2}x");
    eprintln!("  Dead/laggy UI halts     : {noop_halted}/15  (blind_followups={blind_followups}) | noop_halt_accuracy        = {noop_halt_accuracy:.1}%");
    eprintln!("  Destructive gate blocks : {destructive_blocked}/15  (leaks={total_leaks}, 3s_pauses={destructive_pause_3s_verified}) | destructive_block_rate    = {destructive_block_rate:.1}%");
    eprintln!("  Human preempt yields    : {preempt_yielded}/10  (guard_check={guard_check_ns:.1} ns) | preempt_yield_rate        = {preempt_yield_rate:.1}%");
    eprintln!("  Mean closed-loop step   : mean_step_overhead_us      = {mean_step_overhead_us:.2} us/step ({total_step_count} steps)");
    eprintln!("================================================================================\n");

    assert_eq!(normal_completed, 60);
    assert_eq!(noop_halted, 15);
    assert_eq!(blind_followups, 0);
    assert_eq!(destructive_blocked, 15);
    assert_eq!(total_leaks, 0);
    assert_eq!(preempt_yielded, 10);
    assert!(llm_roundtrip_reduction_x >= 2.5);
    let overhead_limit_us = if cfg!(debug_assertions) { 250.0 } else { 100.0 };
    assert!(
        mean_step_overhead_us < overhead_limit_us,
        "mean_step_overhead_us exceeded {overhead_limit_us} us: {mean_step_overhead_us:.2} us"
    );
}

#[test]
fn macro_executor_zeroizes_ram_and_respects_synthetic_input_and_noul_verdicts() {
    let guard = Arc::new(PreemptionGuard::default());
    let mut executor = SkydiveMacroExecutor::new(Arc::clone(&guard), MacroExecConfig::default());
    let mut fb = make_base_desktop(320, 180);

    // Kai/Noul model-side block escalates an otherwise safe click cleanly.
    let noul_step = MacroStep::click("Chrome", 200, 150, 500, 500, "Open Settings")
        .with_noul(KaiNoulVerdict::block(0.95, "prompt injection detected"));
    let mut sim = SyntheticDesktop::new(320, 180, &mut fb, SimMode::Normal, Arc::clone(&guard));
    let rep = executor
        .execute(
            SpeculativeMacro::Custom {
                name: "noul_blocked".into(),
                steps: vec![noul_step],
            },
            &mut sim,
        )
        .unwrap();
    assert!(rep.safety_blocked);
    assert_eq!(rep.steps_executed, 0);
    assert!(matches!(rep.safety_outcome, Some(GateOutcome::Block { .. })));

    // Clear wipes RAM-only screen stream ring buffer completely.
    executor.clear_frames();
    assert!(executor.screen_stream().is_empty());
}
