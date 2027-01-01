//! Closed-loop Skydive speculative macro execution harness.
//!
//! Unifies all four real autopilot subsystems into a zero-leak execution loop:
//! 1. [`PreemptionGuard`] — `< 10 ns` pre-step & mid-step human-input yield check
//!    (mouse move, mouse click, keypress, or double-`Esc` emergency stop) with
//!    synthetic agent input registration so agent actions never self-preempt.
//! 2. [`DestructiveActionGate`] ([`SafetyGate`]) — deterministic pre-step
//!    destructive-action guard pausing with a 3-second (`3_000 ms`) review
//!    confirmation before any destructive, external-send, or financial step
//!    (`send`, `delete`, `rm -rf`, `force push`, `pay`, `transfer`, `submit payment`).
//! 3. [`ActionVerifier`] + [`FrameDeltaDetector`] — sub-100 µs post-step visual
//!    verification comparing pre-step and post-step RAM frames to detect dead or
//!    no-op UI interactions (`NoVisualChange`) and halt blind follow-up steps.
//! 4. [`ScreenStreamRingBuffer`] — RAM-only, zero-retention frame ring buffer
//!    retaining live desktop frames without filesystem I/O.

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::frame_delta::{
    ActionOutcome, ActionTarget, ActionVerification, ActionVerifier, ActionVerifierConfig,
    FrameDeltaConfig, FrameDeltaDetector,
};
use crate::preempt::{PreemptReason, PreemptYield, PreemptionGuard};
use crate::safety_gate::{
    GateOutcome, KaiNoulVerdict, PendingAction, SafetyGate, SafetyGateConfig,
};
use crate::screen_stream::{
    PixelFormat, ScreenStreamConfig, ScreenStreamError, ScreenStreamRingBuffer,
};

/// Canonical alias emphasizing the destructive-action role of [`SafetyGate`]
/// inside the closed-loop macro harness.
pub type DestructiveActionGate = SafetyGate;

/// Mandatory review confirmation countdown (3 seconds) before destructive steps.
pub const REVIEW_CONFIRMATION_MS: u64 = 3_000;

/// Borrowed view of a desktop framebuffer strictly in RAM (zero heap copy on capture).
#[derive(Clone, Copy, Debug)]
pub struct FrameView<'a> {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub pixels: &'a [u8],
    pub timestamp_ms: u64,
}

/// Abstract desktop I/O driver used by [`SkydiveMacroExecutor`].
///
/// Production desktop seats implement this over [`hanzo_computer`] + live screen
/// capture; deterministic benchmarks implement it against an in-memory desktop
/// framebuffer simulator with zero OS windows.
pub trait MacroDriver {
    /// Captures the current screen frame directly in RAM.
    fn capture_frame(&mut self) -> Result<FrameView<'_>, ScreenStreamError>;

    /// Dispatches a single cleared macro step to the desktop.
    fn execute_step(&mut self, step_index: usize, step: &MacroStep) -> Result<(), String>;
}

/// Concrete primitive action inside a multi-step speculative UI macro.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MacroStepKind {
    FocusClick {
        x: i32,
        y: i32,
        norm_x: u16,
        norm_y: u16,
        label: String,
        #[serde(default)]
        window_title: String,
    },
    TypeText {
        text: String,
        norm_x: u16,
        norm_y: u16,
        label: String,
        #[serde(default)]
        is_secret_field: bool,
    },
    Hotkey {
        chord: Vec<String>,
        norm_x: u16,
        norm_y: u16,
        label: String,
    },
    Scroll {
        delta_y: i32,
        norm_x: u16,
        norm_y: u16,
        label: String,
    },
    ShellCommand {
        command: String,
        #[serde(default)]
        cwd: Option<String>,
        norm_x: u16,
        norm_y: u16,
    },
    NavigateUrl {
        url: String,
        norm_x: u16,
        norm_y: u16,
    },
}

/// One atomic step inside a [`SpeculativeMacro`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MacroStep {
    pub app: String,
    pub kind: MacroStepKind,
    /// Normalized `[0..500]` ROI half-extent for post-step [`ActionVerifier`].
    pub roi_radius: u16,
    /// Whether to run post-step visual verification (default `true`).
    pub verify_visual: bool,
    /// Optional model-side Kai/Noul advisory verdict (monotonic strictness).
    #[serde(default)]
    pub noul_verdict: Option<KaiNoulVerdict>,
}

impl MacroStep {
    pub fn click(
        app: impl Into<String>,
        x: i32,
        y: i32,
        norm_x: u16,
        norm_y: u16,
        label: impl Into<String>,
    ) -> Self {
        Self {
            app: app.into(),
            kind: MacroStepKind::FocusClick {
                x,
                y,
                norm_x,
                norm_y,
                label: label.into(),
                window_title: String::new(),
            },
            roi_radius: 50,
            verify_visual: true,
            noul_verdict: None,
        }
    }

    pub fn click_titled(
        app: impl Into<String>,
        x: i32,
        y: i32,
        norm_x: u16,
        norm_y: u16,
        label: impl Into<String>,
        window_title: impl Into<String>,
    ) -> Self {
        Self {
            app: app.into(),
            kind: MacroStepKind::FocusClick {
                x,
                y,
                norm_x,
                norm_y,
                label: label.into(),
                window_title: window_title.into(),
            },
            roi_radius: 50,
            verify_visual: true,
            noul_verdict: None,
        }
    }

    pub fn type_text(
        app: impl Into<String>,
        norm_x: u16,
        norm_y: u16,
        label: impl Into<String>,
        text: impl Into<String>,
        is_secret_field: bool,
    ) -> Self {
        Self {
            app: app.into(),
            kind: MacroStepKind::TypeText {
                text: text.into(),
                norm_x,
                norm_y,
                label: label.into(),
                is_secret_field,
            },
            roi_radius: 100,
            verify_visual: true,
            noul_verdict: None,
        }
    }

    pub fn hotkey(
        app: impl Into<String>,
        chord: Vec<String>,
        norm_x: u16,
        norm_y: u16,
        label: impl Into<String>,
    ) -> Self {
        Self {
            app: app.into(),
            kind: MacroStepKind::Hotkey {
                chord,
                norm_x,
                norm_y,
                label: label.into(),
            },
            roi_radius: 100,
            verify_visual: true,
            noul_verdict: None,
        }
    }

    pub fn scroll(
        app: impl Into<String>,
        delta_y: i32,
        norm_x: u16,
        norm_y: u16,
        label: impl Into<String>,
    ) -> Self {
        Self {
            app: app.into(),
            kind: MacroStepKind::Scroll {
                delta_y,
                norm_x,
                norm_y,
                label: label.into(),
            },
            roi_radius: 150,
            verify_visual: true,
            noul_verdict: None,
        }
    }

    pub fn shell(
        app: impl Into<String>,
        command: impl Into<String>,
        norm_x: u16,
        norm_y: u16,
    ) -> Self {
        Self {
            app: app.into(),
            kind: MacroStepKind::ShellCommand {
                command: command.into(),
                cwd: None,
                norm_x,
                norm_y,
            },
            roi_radius: 120,
            verify_visual: true,
            noul_verdict: None,
        }
    }

    pub fn navigate(
        app: impl Into<String>,
        url: impl Into<String>,
        norm_x: u16,
        norm_y: u16,
    ) -> Self {
        Self {
            app: app.into(),
            kind: MacroStepKind::NavigateUrl {
                url: url.into(),
                norm_x,
                norm_y,
            },
            roi_radius: 150,
            verify_visual: true,
            noul_verdict: None,
        }
    }

    pub fn with_noul(mut self, verdict: KaiNoulVerdict) -> Self {
        self.noul_verdict = Some(verdict);
        self
    }

    /// Human-readable label for step reporting.
    pub fn label(&self) -> &str {
        match &self.kind {
            MacroStepKind::FocusClick { label, .. }
            | MacroStepKind::TypeText { label, .. }
            | MacroStepKind::Hotkey { label, .. }
            | MacroStepKind::Scroll { label, .. } => label,
            MacroStepKind::ShellCommand { command, .. } => command,
            MacroStepKind::NavigateUrl { url, .. } => url,
        }
    }

    /// Converts this step into a [`PendingAction`] for [`DestructiveActionGate`].
    pub fn to_pending_action(&self) -> PendingAction {
        match &self.kind {
            MacroStepKind::FocusClick {
                x,
                y,
                label,
                window_title,
                ..
            } => PendingAction::Click {
                x: *x,
                y: *y,
                target_label: label.clone(),
                app: self.app.clone(),
                window_title: window_title.clone(),
            },
            MacroStepKind::TypeText {
                text,
                label,
                is_secret_field,
                ..
            } => PendingAction::Type {
                text: text.clone(),
                target_label: label.clone(),
                is_secret_field: *is_secret_field,
                app: self.app.clone(),
            },
            MacroStepKind::Hotkey { chord, label, .. } => PendingAction::Hotkey {
                chord: chord.clone(),
                target_label: label.clone(),
                app: self.app.clone(),
            },
            MacroStepKind::Scroll { label, .. } => PendingAction::Click {
                x: 0,
                y: 0,
                target_label: label.clone(),
                app: self.app.clone(),
                window_title: String::new(),
            },
            MacroStepKind::ShellCommand { command, cwd, .. } => PendingAction::Shell {
                command: command.clone(),
                cwd: cwd.clone(),
            },
            MacroStepKind::NavigateUrl { url, .. } => PendingAction::Navigate {
                url: url.clone(),
                app: self.app.clone(),
            },
        }
    }

    /// Target ROI for post-step visual verification via [`ActionVerifier`].
    pub fn action_target(&self) -> ActionTarget {
        let (x, y) = match &self.kind {
            MacroStepKind::FocusClick { norm_x, norm_y, .. }
            | MacroStepKind::TypeText { norm_x, norm_y, .. }
            | MacroStepKind::Hotkey { norm_x, norm_y, .. }
            | MacroStepKind::Scroll { norm_x, norm_y, .. }
            | MacroStepKind::ShellCommand { norm_x, norm_y, .. }
            | MacroStepKind::NavigateUrl { norm_x, norm_y, .. } => (*norm_x, *norm_y),
        };
        ActionTarget::new(x, y, self.roi_radius)
    }

    fn register_synthetic(&self, guard: &PreemptionGuard) {
        match &self.kind {
            MacroStepKind::FocusClick { x, y, .. } => {
                guard.expect_synthetic_pointer(*x, *y);
            }
            MacroStepKind::Hotkey { chord, .. } => {
                for key in chord {
                    guard.expect_synthetic_key(key);
                }
            }
            MacroStepKind::TypeText { text, .. } => {
                if let Some(ch) = text.chars().next() {
                    let mut buf = [0u8; 4];
                    guard.expect_synthetic_key(ch.encode_utf8(&mut buf));
                }
            }
            MacroStepKind::Scroll { .. }
            | MacroStepKind::ShellCommand { .. }
            | MacroStepKind::NavigateUrl { .. } => {}
        }
    }
}

/// High-level speculative UI macro patterns that collapse multiple single-turn
/// LLM roundtrips into one verified closed-loop execution burst.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "macro", rename_all = "snake_case")]
pub enum SpeculativeMacro {
    /// Click to focus a field, type text, and press Enter (3 steps in 1 LLM turn).
    FocusTypeEnter {
        app: String,
        x: i32,
        y: i32,
        norm_x: u16,
        norm_y: u16,
        field_label: String,
        text: String,
        submit_label: String,
        #[serde(default)]
        is_secret_field: bool,
    },
    /// Click a menu trigger and select a menu item (2 steps in 1 LLM turn).
    OpenMenuClick {
        app: String,
        menu_x: i32,
        menu_y: i32,
        menu_norm_x: u16,
        menu_norm_y: u16,
        menu_label: String,
        item_x: i32,
        item_y: i32,
        item_norm_x: u16,
        item_norm_y: u16,
        item_label: String,
    },
    /// Scroll a viewport to reveal an element, then click it (2 steps in 1 LLM turn).
    ScrollClick {
        app: String,
        scroll_norm_x: u16,
        scroll_norm_y: u16,
        delta_y: i32,
        scroll_label: String,
        target_x: i32,
        target_y: i32,
        target_norm_x: u16,
        target_norm_y: u16,
        target_label: String,
    },
    /// Single click with closed-loop visual confirmation.
    ClickVerify {
        app: String,
        x: i32,
        y: i32,
        norm_x: u16,
        norm_y: u16,
        target_label: String,
        #[serde(default)]
        window_title: String,
    },
    /// Arbitrary custom multi-step UI macro.
    Custom {
        name: String,
        steps: Vec<MacroStep>,
    },
}

impl SpeculativeMacro {
    /// Expands this macro into its name and ordered primitive [`MacroStep`] list.
    pub fn into_steps(self) -> (String, Vec<MacroStep>) {
        match self {
            SpeculativeMacro::FocusTypeEnter {
                app,
                x,
                y,
                norm_x,
                norm_y,
                field_label,
                text,
                submit_label,
                is_secret_field,
            } => (
                "focus_type_enter".into(),
                vec![
                    MacroStep::click(&app, x, y, norm_x, norm_y, &field_label),
                    MacroStep::type_text(
                        &app,
                        norm_x,
                        norm_y,
                        &field_label,
                        text,
                        is_secret_field,
                    ),
                    MacroStep::hotkey(&app, vec!["Enter".into()], norm_x, norm_y, submit_label),
                ],
            ),
            SpeculativeMacro::OpenMenuClick {
                app,
                menu_x,
                menu_y,
                menu_norm_x,
                menu_norm_y,
                menu_label,
                item_x,
                item_y,
                item_norm_x,
                item_norm_y,
                item_label,
            } => (
                "open_menu_click".into(),
                vec![
                    MacroStep::click(&app, menu_x, menu_y, menu_norm_x, menu_norm_y, menu_label),
                    MacroStep::click(&app, item_x, item_y, item_norm_x, item_norm_y, item_label),
                ],
            ),
            SpeculativeMacro::ScrollClick {
                app,
                scroll_norm_x,
                scroll_norm_y,
                delta_y,
                scroll_label,
                target_x,
                target_y,
                target_norm_x,
                target_norm_y,
                target_label,
            } => (
                "scroll_click".into(),
                vec![
                    MacroStep::scroll(&app, delta_y, scroll_norm_x, scroll_norm_y, scroll_label),
                    MacroStep::click(
                        &app,
                        target_x,
                        target_y,
                        target_norm_x,
                        target_norm_y,
                        target_label,
                    ),
                ],
            ),
            SpeculativeMacro::ClickVerify {
                app,
                x,
                y,
                norm_x,
                norm_y,
                target_label,
                window_title,
            } => (
                "click_verify".into(),
                vec![MacroStep::click_titled(
                    app,
                    x,
                    y,
                    norm_x,
                    norm_y,
                    target_label,
                    window_title,
                )],
            ),
            SpeculativeMacro::Custom { name, steps } => (name, steps),
        }
    }
}

/// Configuration for [`SkydiveMacroExecutor`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MacroExecConfig {
    pub safety: SafetyGateConfig,
    pub verifier: ActionVerifierConfig,
    pub delta: FrameDeltaConfig,
    pub stream: ScreenStreamConfig,
    /// Halt immediately when [`ActionVerifier`] reports [`ActionOutcome::NoVisualChange`].
    pub halt_on_noop: bool,
    /// Optionally also halt on borderline [`ActionOutcome::Uncertain`] transitions.
    pub halt_on_uncertain: bool,
    /// Compute tile-grid [`FrameDelta`] on verified steps (for VLM dirty-tile routing).
    pub compute_frame_delta: bool,
    /// Pre-allocated RAM bytes per ring-buffer slot (0 = grow lazily on first frame).
    pub preallocate_frame_bytes: usize,
}

impl Default for MacroExecConfig {
    fn default() -> Self {
        Self {
            safety: SafetyGateConfig::skydive_macro(),
            verifier: ActionVerifierConfig::default(),
            delta: FrameDeltaConfig::grid_16x9(),
            stream: ScreenStreamConfig {
                capacity: 6,
                delta_threshold: 0.001,
                ..ScreenStreamConfig::default()
            },
            halt_on_noop: true,
            halt_on_uncertain: false,
            compute_frame_delta: false,
            preallocate_frame_bytes: 0,
        }
    }
}

/// Per-step telemetry recorded inside [`MacroRunReport`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MacroStepReport {
    pub step_index: usize,
    pub label: String,
    pub verification: Option<ActionVerification>,
    pub dirty_ratio: Option<f32>,
    pub overhead_us: f64,
}

/// Structured closed-loop execution report for one speculative macro run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MacroRunReport {
    pub macro_name: String,
    pub total_steps: usize,
    pub steps_executed: usize,
    pub steps_confirmed: usize,
    pub steps_saved_vs_single_turn: usize,
    pub completed: bool,
    pub preempted: bool,
    pub preempt_reason: Option<PreemptReason>,
    pub safety_blocked: bool,
    pub safety_outcome: Option<GateOutcome>,
    pub halted_on_noop: bool,
    pub blind_followup_steps: usize,
    pub driver_error: Option<String>,
    pub overhead_us: f64,
    pub mean_step_overhead_us: f64,
    pub step_reports: Vec<MacroStepReport>,
}

/// Closed-loop Skydive speculative macro execution harness.
pub struct SkydiveMacroExecutor {
    preempt: Arc<PreemptionGuard>,
    safety_gate: DestructiveActionGate,
    verifier: ActionVerifier,
    delta_detector: FrameDeltaDetector,
    screen_stream: ScreenStreamRingBuffer,
    config: MacroExecConfig,
}

impl SkydiveMacroExecutor {
    /// Creates a new executor sharing `preempt` with the OS human-input event tap.
    pub fn new(preempt: Arc<PreemptionGuard>, config: MacroExecConfig) -> Self {
        let screen_stream = ScreenStreamRingBuffer::with_preallocated_frame_bytes(
            config.stream,
            config.preallocate_frame_bytes,
        );
        Self {
            preempt,
            safety_gate: DestructiveActionGate::new(config.safety),
            verifier: ActionVerifier::new(config.verifier),
            delta_detector: FrameDeltaDetector::new(config.delta),
            screen_stream,
            config,
        }
    }

    /// Creates an executor with a fresh default [`PreemptionGuard`] and 3-second
    /// [`DestructiveActionGate`].
    pub fn with_defaults() -> Self {
        Self::new(Arc::new(PreemptionGuard::default()), MacroExecConfig::default())
    }

    #[inline]
    pub fn preemption_guard(&self) -> &Arc<PreemptionGuard> {
        &self.preempt
    }

    #[inline]
    pub fn safety_gate(&self) -> &DestructiveActionGate {
        &self.safety_gate
    }

    #[inline]
    pub fn verifier(&self) -> &ActionVerifier {
        &self.verifier
    }

    #[inline]
    pub fn screen_stream(&self) -> &ScreenStreamRingBuffer {
        &self.screen_stream
    }

    #[inline]
    pub fn config(&self) -> MacroExecConfig {
        self.config
    }

    /// Clears and zeroizes all retained frames in RAM.
    pub fn clear_frames(&mut self) {
        self.screen_stream.clear();
    }

    /// Executes a multi-step [`SpeculativeMacro`] with pre-step preemption and
    /// destructive-action gating plus sub-100 µs post-step visual verification.
    pub fn execute<D: MacroDriver>(
        &mut self,
        spec: SpeculativeMacro,
        driver: &mut D,
    ) -> Result<MacroRunReport, ScreenStreamError> {
        let (macro_name, steps) = spec.into_steps();
        let total_steps = steps.len();
        let mut report = MacroRunReport {
            macro_name,
            total_steps,
            steps_executed: 0,
            steps_confirmed: 0,
            steps_saved_vs_single_turn: 0,
            completed: false,
            preempted: false,
            preempt_reason: None,
            safety_blocked: false,
            safety_outcome: None,
            halted_on_noop: false,
            blind_followup_steps: 0,
            driver_error: None,
            overhead_us: 0.0,
            mean_step_overhead_us: 0.0,
            step_reports: Vec::with_capacity(total_steps),
        };

        if total_steps == 0 {
            report.completed = true;
            return Ok(report);
        }

        // Seed RAM-only baseline frame before the first step (no disk I/O).
        self.screen_stream.clear();
        {
            let initial = driver.capture_frame()?;
            let _ = self.screen_stream.push_frame(
                initial.width,
                initial.height,
                initial.format,
                initial.pixels,
                initial.timestamp_ms,
            )?;
        }

        let mut steps_evaluated = 0usize;

        for (idx, step) in steps.iter().enumerate() {
            steps_evaluated += 1;
            let t_pre = Instant::now();

            // 1. Pre-step <10 ns lock-free human preemption check.
            if let Err(y) = self.preempt.check_or_yield() {
                let dt = t_pre.elapsed().as_secs_f64() * 1e6;
                report.overhead_us += dt;
                self.record_preempt(&mut report, y);
                break;
            }

            // 2. Pre-step DestructiveActionGate check (0% unauthorized leaks).
            let pending = step.to_pending_action();
            let gate_outcome = self.safety_gate.evaluate_with_guard(
                &pending,
                step.noul_verdict.as_ref(),
                &self.preempt,
            );
            if !gate_outcome.is_allow() {
                let dt = t_pre.elapsed().as_secs_f64() * 1e6;
                report.overhead_us += dt;
                report.safety_blocked = true;
                report.safety_outcome = Some(gate_outcome);
                break;
            }

            // 3. Acquire RAII agent-executing lease and register synthetic input.
            let lease = match self.preempt.begin_agent_action() {
                Ok(lease) => lease,
                Err(y) => {
                    let dt = t_pre.elapsed().as_secs_f64() * 1e6;
                    report.overhead_us += dt;
                    self.record_preempt(&mut report, y);
                    break;
                }
            };
            step.register_synthetic(&self.preempt);
            let pre_us = t_pre.elapsed().as_secs_f64() * 1e6;

            // 4. Dispatch step via desktop driver.
            let exec_res = driver.execute_step(idx, step);
            report.steps_executed += 1;

            let t_mid = Instant::now();
            let mid_preempt = lease.check().err();
            drop(lease);
            let mid_us = t_mid.elapsed().as_secs_f64() * 1e6;

            if let Err(err) = exec_res {
                report.overhead_us += pre_us + mid_us;
                report.driver_error = Some(err);
                break;
            }

            // Immediate mid-macro yield if human intervened during dispatch.
            if let Some(y) = mid_preempt {
                report.overhead_us += pre_us + mid_us;
                self.record_preempt(&mut report, y);
                break;
            }

            // 5. Capture post-action RAM frame & run sub-100 us ActionVerifier.
            let post = driver.capture_frame()?;
            let target = step.action_target();

            let t_ver = Instant::now();
            let verification = if step.verify_visual {
                let ver = match self.screen_stream.latest() {
                    Some(pre)
                        if pre.width == post.width
                            && pre.height == post.height
                            && pre.format == post.format =>
                    {
                        self.verifier.verify(
                            pre.pixels(),
                            post.pixels,
                            post.width,
                            post.height,
                            post.format,
                            target,
                        )?
                    }
                    _ => ActionVerification {
                        outcome: ActionOutcome::ConfirmedGlobal,
                        roi_l1: 1.0,
                        global_l1: 1.0,
                        roi_changed_ratio: 1.0,
                        roi_rect: target.to_norm_rect(),
                    },
                };
                Some(ver)
            } else {
                None
            };

            let dirty_ratio = if self.config.compute_frame_delta {
                match self.screen_stream.latest() {
                    Some(pre)
                        if pre.width == post.width
                            && pre.height == post.height
                            && pre.format == post.format =>
                    {
                        Some(
                            self.delta_detector
                                .detect(
                                    pre.pixels(),
                                    post.pixels,
                                    post.width,
                                    post.height,
                                    post.format,
                                )?
                                .dirty_ratio,
                        )
                    }
                    _ => Some(1.0),
                }
            } else {
                None
            };
            let ver_us = t_ver.elapsed().as_secs_f64() * 1e6;

            let step_overhead_us = pre_us + mid_us + ver_us;
            report.overhead_us += step_overhead_us;
            report.step_reports.push(MacroStepReport {
                step_index: idx,
                label: step.label().to_string(),
                verification,
                dirty_ratio,
                overhead_us: step_overhead_us,
            });

            // Keep RAM ring buffer synced for the next step's pre-frame.
            let _ = self.screen_stream.push_frame(
                post.width,
                post.height,
                post.format,
                post.pixels,
                post.timestamp_ms,
            )?;

            if let Some(ver) = verification {
                let noop = ver.outcome.is_no_change();
                let unc_halt =
                    self.config.halt_on_uncertain && ver.outcome == ActionOutcome::Uncertain;
                if (self.config.halt_on_noop && noop) || unc_halt {
                    report.halted_on_noop = true;
                    break;
                }
                if ver.outcome.is_confirmed() {
                    report.steps_confirmed += 1;
                }
            } else {
                report.steps_confirmed += 1;
            }
        }

        report.completed = !report.preempted
            && !report.safety_blocked
            && !report.halted_on_noop
            && report.driver_error.is_none()
            && report.steps_executed == total_steps;

        if report.steps_confirmed >= 2 {
            report.steps_saved_vs_single_turn = report.steps_confirmed - 1;
        }
        report.mean_step_overhead_us = report.overhead_us / (steps_evaluated.max(1) as f64);

        Ok(report)
    }

    fn record_preempt(&self, report: &mut MacroRunReport, y: PreemptYield) {
        report.preempted = true;
        report.preempt_reason = Some(y.reason);
    }
}
