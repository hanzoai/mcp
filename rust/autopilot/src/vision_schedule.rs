//! Zero-allocation power-aware [`AdaptiveFrameScheduler`] for Skydive screen capture.
//!
//! Dynamically scales desktop frame capture between four cadence tiers driven by
//! [`FrameDelta`] dirty ratio, [`ActionVerifier`] transitions, [`PreemptionGuard`]
//! human activity, active [`SkydiveMacroExecutor`] runs, and live voice-vision queries:
//! - [`CaptureTier::Idle`] (`2 Hz` / `500 ms`): `0%` dirty for `>= 2.0 s` and no active
//!   macro or voice-vision query.
//! - [`CaptureTier::Watch`] (`8 Hz` / `125 ms`): ambient monitoring / subtle cursor or
//!   clock updates (`0 < dirty <= 2%`).
//! - [`CaptureTier::Interactive`] (`20 Hz` / `50 ms`): typing, scrolling, dropdowns,
//!   human cursor motion (`2% < dirty <= 15%`).
//! - [`CaptureTier::Burst`] (`60 Hz` / `16.67 ms`): active macro verification, rapid
//!   window transitions (`dirty > 15%`), or post-click verification window with
//!   **instant `0 ms` wake-up** to `60 Hz` on the first dirty trigger or action dispatch.
//!
//! Includes asymmetric hysteresis (instant upgrade, smooth exponential cool-down so
//! tiers never chatter) and zero-allocation frame-budget telemetry (`< 0.5 µs/tick`).

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

use crate::frame_delta::{ActionOutcome, ActionVerification, FrameDelta};
use crate::preempt::{PreemptState, PreemptionGuard};

/// Inter-frame period in microseconds for [`CaptureTier::Idle`] (`2 Hz` / `500 ms`).
pub const IDLE_INTERVAL_US: u64 = 500_000;
/// Inter-frame period in microseconds for [`CaptureTier::Watch`] (`8 Hz` / `125 ms`).
pub const WATCH_INTERVAL_US: u64 = 125_000;
/// Inter-frame period in microseconds for [`CaptureTier::Interactive`] (`20 Hz` / `50 ms`).
pub const INTERACTIVE_INTERVAL_US: u64 = 50_000;
/// Inter-frame period in microseconds for [`CaptureTier::Burst`] (`60 Hz` / `16.67 ms`).
pub const BURST_INTERVAL_US: u64 = 16_666;

/// Four power-aware Skydive capture cadence tiers.
#[repr(u8)]
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTier {
    /// `2 Hz` (`500 ms`): screen completely static (`0%` dirty for `>= 2.0 s`).
    Idle = 0,
    /// `8 Hz` (`125 ms`): ambient monitoring (`0 < dirty <= 2%`).
    #[default]
    Watch = 1,
    /// `20 Hz` (`50 ms`): active typing, scrolling, dropdowns, human cursor motion (`2% < dirty <= 15%`).
    Interactive = 2,
    /// `60 Hz` (`16.67 ms`): active macro verification, rapid window transitions (`dirty > 15%`),
    /// or post-click verification window.
    Burst = 3,
}

impl CaptureTier {
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Target inter-frame capture interval in microseconds.
    #[inline]
    pub const fn interval_us(self) -> u64 {
        match self {
            Self::Idle => IDLE_INTERVAL_US,
            Self::Watch => WATCH_INTERVAL_US,
            Self::Interactive => INTERACTIVE_INTERVAL_US,
            Self::Burst => BURST_INTERVAL_US,
        }
    }

    /// Target capture frequency in Hz.
    #[inline]
    pub const fn target_hz(self) -> u16 {
        match self {
            Self::Idle => 2,
            Self::Watch => 8,
            Self::Interactive => 20,
            Self::Burst => 60,
        }
    }

    /// Next lower cadence tier for stepwise smooth cool-down.
    #[inline]
    pub const fn step_down(self) -> Self {
        match self {
            Self::Burst => Self::Interactive,
            Self::Interactive => Self::Watch,
            Self::Watch => Self::Idle,
            Self::Idle => Self::Idle,
        }
    }
}

/// Primary reason the scheduler selected or held a [`CaptureTier`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleReason {
    /// Static desktop (`0%` dirty) persisted past the idle threshold (`>= 2.0 s`).
    IdleTimeout,
    /// Subtle cursor blink, clock update, or ambient change (`0 < dirty <= 2%`).
    #[default]
    AmbientMotion,
    /// Typing, scrolling, dropdowns, or moderate UI motion (`2% < dirty <= 15%`).
    InteractiveMotion,
    /// Active human input detected via [`PreemptionGuard`] or event tap.
    HumanActivity,
    /// Rapid window transition, modal popup, or large scene change (`dirty > 15%`).
    RapidTransition,
    /// Active [`crate::SkydiveMacroExecutor`] step or `PreemptState::AgentExecuting`.
    MacroVerification,
    /// Instant `0 ms` post-click / action verification burst window.
    PostActionWindow,
    /// Active live voice-vision query keeping desktop perception crisp.
    VoiceVisionQuery,
    /// Smooth exponential cool-down hold preventing rapid tier chatter.
    HysteresisHold,
}

/// Tunable thresholds and cool-down windows for [`AdaptiveFrameScheduler`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SchedulerConfig {
    /// Upper dirty-ratio bound for `Watch` (`0 < dirty <= 0.02`, default `0.02`).
    pub watch_max_dirty: f32,
    /// Upper dirty-ratio bound for `Interactive` (`0.02 < dirty <= 0.15`, default `0.15`).
    pub interactive_max_dirty: f32,
    /// Continuous `0%` dirty duration required before entering `Idle` (default `2_000_000 µs` = `2.0 s`).
    pub idle_enter_us: u64,
    /// Post-click / action verification burst hold duration (default `250_000 µs` = `250 ms`).
    pub post_action_burst_us: u64,
    /// Base cool-down hold when descending `Burst -> Interactive` (default `250_000 µs` = `250 ms`).
    pub burst_cooldown_us: u64,
    /// Base cool-down hold when descending `Interactive -> Watch` (default `500_000 µs` = `500 ms`).
    pub interactive_cooldown_us: u64,
    /// Base cool-down hold when descending `Watch -> Idle` after static onset (default `2_000_000 µs`).
    pub watch_cooldown_us: u64,
    /// Exponential time constant (microseconds) for dirty-ratio envelope decay (default `350_000 µs`).
    pub decay_tau_us: u64,
    /// Anti-chatter window (microseconds): rapid re-escalation within this window doubles
    /// cool-down hold up to `max_chatter_shift` doublings (default `1_000_000 µs`).
    pub chatter_window_us: u64,
    /// Maximum cool-down doubling exponent (`0..=2`, default `2` -> up to `4×` hold).
    pub max_chatter_shift: u8,
    /// When `true`, the first dirty frame arriving while `Idle` triggers an instant `0 ms`
    /// `60 Hz` wake-up burst probe (default `false` so subtle clock ticks stay in `Watch`,
    /// while `dirty > 15%`, `action_triggered`, and `macro_active` always wake to `Burst`).
    pub wake_burst_on_any_idle_dirty: bool,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            watch_max_dirty: 0.02,
            interactive_max_dirty: 0.15,
            idle_enter_us: 2_000_000,
            post_action_burst_us: 250_000,
            burst_cooldown_us: 250_000,
            interactive_cooldown_us: 500_000,
            watch_cooldown_us: 2_000_000,
            decay_tau_us: 350_000,
            chatter_window_us: 1_000_000,
            max_chatter_shift: 2,
            wake_burst_on_any_idle_dirty: false,
        }
    }
}

impl SchedulerConfig {
    #[inline]
    fn normalized(mut self) -> Self {
        self.watch_max_dirty = self.watch_max_dirty.clamp(0.0001, 0.5);
        self.interactive_max_dirty = self
            .interactive_max_dirty
            .clamp(self.watch_max_dirty, 1.0);
        self.idle_enter_us = self.idle_enter_us.max(100_000);
        self.post_action_burst_us = self.post_action_burst_us.max(BURST_INTERVAL_US);
        self.burst_cooldown_us = self.burst_cooldown_us.max(BURST_INTERVAL_US);
        self.interactive_cooldown_us = self.interactive_cooldown_us.max(INTERACTIVE_INTERVAL_US);
        self.watch_cooldown_us = self.watch_cooldown_us.max(self.idle_enter_us);
        self.decay_tau_us = self.decay_tau_us.max(50_000);
        self.max_chatter_shift = self.max_chatter_shift.min(3);
        self
    }
}

/// Zero-allocation signal bundle driving [`AdaptiveFrameScheduler::tick`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SchedulerSignals {
    /// Monotonic timestamp in microseconds.
    pub now_us: u64,
    /// Tile dirty ratio in `[0.0, 1.0]` from [`FrameDelta::dirty_ratio`].
    pub dirty_ratio: f32,
    /// True when `dirty_ratio` reflects a newly captured/diffed frame on this tick.
    pub frame_sampled: bool,
    /// True while [`crate::SkydiveMacroExecutor`] is actively executing a macro.
    pub macro_active: bool,
    /// Latest [`ActionOutcome`] from [`crate::ActionVerifier`], if verified on this tick.
    pub action_outcome: Option<ActionOutcome>,
    /// True when an action/click was just dispatched (instant `0 ms` wake-up to `60 Hz`).
    pub action_triggered: bool,
    /// Current state of [`PreemptionGuard`].
    pub preempt_state: PreemptState,
    /// True when human mouse or keyboard activity was observed on this tick.
    pub human_active: bool,
    /// True while a live voice-vision query is active.
    pub voice_vision_active: bool,
}

impl Default for SchedulerSignals {
    fn default() -> Self {
        Self {
            now_us: 0,
            dirty_ratio: 0.0,
            frame_sampled: false,
            macro_active: false,
            action_outcome: None,
            action_triggered: false,
            preempt_state: PreemptState::Active,
            human_active: false,
            voice_vision_active: false,
        }
    }
}

impl SchedulerSignals {
    /// Constructs [`SchedulerSignals`] directly from live Autopilot subsystem states
    /// with zero heap allocations.
    #[inline]
    pub fn from_components(
        now_us: u64,
        delta: Option<&FrameDelta>,
        verification: Option<&ActionVerification>,
        guard: Option<&PreemptionGuard>,
        macro_active: bool,
        voice_vision_active: bool,
    ) -> Self {
        let preempt_state = guard.map_or(PreemptState::Active, PreemptionGuard::state);
        Self {
            now_us,
            dirty_ratio: delta.map_or(0.0, |d| d.dirty_ratio),
            frame_sampled: delta.is_some(),
            macro_active,
            action_outcome: verification.map(|v| v.outcome),
            action_triggered: false,
            preempt_state,
            human_active: preempt_state == PreemptState::PreemptedByUser,
            voice_vision_active,
        }
    }
}

/// Output produced on every [`AdaptiveFrameScheduler::tick`] call (strictly `Copy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleDecision {
    pub tier: CaptureTier,
    pub prev_tier: CaptureTier,
    /// True when the caller should capture a desktop frame on this tick.
    pub should_capture: bool,
    /// Target inter-frame cadence interval in microseconds.
    pub interval_us: u64,
    /// Target capture frequency in Hz (`2`, `8`, `20`, or `60`).
    pub target_hz: u16,
    /// Monotonic timestamp (microseconds) when the next capture is due.
    pub next_capture_us: u64,
    /// Primary reason governing this tick's tier.
    pub reason: ScheduleReason,
}

/// Live frame-budget and latency telemetry snapshot (zero heap allocations).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SchedulerTelemetry {
    pub total_ticks: u64,
    pub captures_executed: u64,
    pub captures_skipped: u64,
    /// Equivalent fixed 60 Hz captures over the elapsed simulated wall time.
    pub baseline_60hz_captures: u64,
    /// Percentage of captures saved relative to fixed 60 Hz (`0.0..=100.0`).
    pub captures_saved_pct: f64,
    /// Effective mean capture rate in Hz across the elapsed window.
    pub effective_mean_hz: f64,
    /// Elapsed monotonic duration in microseconds.
    pub elapsed_us: u64,
    /// Worst-case wake-up reaction latency in microseconds on burst/action triggers.
    pub worst_reaction_latency_us: u64,
    /// Worst-case inter-capture cadence in microseconds while actively in `Burst` tier.
    pub worst_burst_cadence_us: u64,
    /// Total number of tier transitions (anti-chatter indicator).
    pub tier_transitions: u64,
    /// Monotonic time spent in each tier (`[Idle, Watch, Interactive, Burst]`) in µs.
    pub tier_time_us: [u64; 4],
    /// Captures executed in each tier (`[Idle, Watch, Interactive, Burst]`).
    pub tier_captures: [u64; 4],
}

/// Zero-allocation adaptive desktop frame capture scheduler.
#[derive(Clone, Copy, Debug)]
pub struct AdaptiveFrameScheduler {
    config: SchedulerConfig,
    tier: CaptureTier,
    reason: ScheduleReason,
    initialized: bool,
    start_us: u64,
    last_tick_us: u64,
    last_capture_us: u64,
    next_capture_us: u64,
    clean_since_us: u64,
    tier_entered_us: u64,
    last_high_signal_us: u64,
    last_downgrade_us: u64,
    post_action_until_us: u64,
    last_preempt_epoch: u64,
    smoothed_dirty: f32,
    chatter_shift: u8,
    burst_capture_seen: bool,
    last_burst_capture_us: u64,
    // Telemetry counters (stack-only, zero heap allocations).
    total_ticks: u64,
    captures_executed: u64,
    captures_skipped: u64,
    worst_reaction_latency_us: u64,
    worst_burst_cadence_us: u64,
    tier_transitions: u64,
    tier_time_us: [u64; 4],
    tier_captures: [u64; 4],
}

impl Default for AdaptiveFrameScheduler {
    fn default() -> Self {
        Self::new(SchedulerConfig::default())
    }
}

impl AdaptiveFrameScheduler {
    /// Creates a new scheduler starting in [`CaptureTier::Watch`] (`8 Hz`).
    pub fn new(config: SchedulerConfig) -> Self {
        Self {
            config: config.normalized(),
            tier: CaptureTier::Watch,
            reason: ScheduleReason::AmbientMotion,
            initialized: false,
            start_us: 0,
            last_tick_us: 0,
            last_capture_us: 0,
            next_capture_us: 0,
            clean_since_us: 0,
            tier_entered_us: 0,
            last_high_signal_us: 0,
            last_downgrade_us: 0,
            post_action_until_us: 0,
            last_preempt_epoch: 0,
            smoothed_dirty: 0.0,
            chatter_shift: 0,
            burst_capture_seen: false,
            last_burst_capture_us: 0,
            total_ticks: 0,
            captures_executed: 0,
            captures_skipped: 0,
            worst_reaction_latency_us: 0,
            worst_burst_cadence_us: 0,
            tier_transitions: 0,
            tier_time_us: [0; 4],
            tier_captures: [0; 4],
        }
    }

    #[inline]
    pub const fn config(&self) -> SchedulerConfig {
        self.config
    }

    #[inline]
    pub const fn tier(&self) -> CaptureTier {
        self.tier
    }

    #[inline]
    pub const fn reason(&self) -> ScheduleReason {
        self.reason
    }

    #[inline]
    pub const fn next_capture_us(&self) -> u64 {
        self.next_capture_us
    }

    #[inline]
    pub const fn smoothed_dirty(&self) -> f32 {
        self.smoothed_dirty
    }

    /// Lock-free O(1) check whether a desktop capture is due at `now_us`.
    #[inline]
    pub const fn should_capture(&self, now_us: u64) -> bool {
        !self.initialized || now_us >= self.next_capture_us
    }

    /// Immediately wakes the scheduler to [`CaptureTier::Burst`] (`60 Hz`, `0 ms` lag)
    /// for the post-action verification window.
    #[inline]
    pub fn trigger_action_burst(&mut self, now_us: u64) {
        self.post_action_until_us = self
            .post_action_until_us
            .max(now_us.saturating_add(self.config.post_action_burst_us));
        self.last_high_signal_us = now_us;
        self.clean_since_us = now_us;
        if self.tier != CaptureTier::Burst {
            self.tier_transitions = self.tier_transitions.saturating_add(1);
            self.tier = CaptureTier::Burst;
            self.tier_entered_us = now_us;
            self.burst_capture_seen = false;
        }
        self.reason = ScheduleReason::PostActionWindow;
        self.next_capture_us = now_us;
    }

    /// Reads [`PreemptionGuard`] lock-free and signals human activity if a new
    /// preemption epoch occurred since the last observation.
    #[inline]
    pub fn observe_preemption(&mut self, guard: &PreemptionGuard) -> bool {
        let epoch = guard.epoch();
        let state = guard.state();
        let fresh_human = epoch != self.last_preempt_epoch
            && matches!(state, PreemptState::PreemptedByUser | PreemptState::Stopped);
        self.last_preempt_epoch = epoch;
        fresh_human || state == PreemptState::PreemptedByUser
    }

    /// Resets scheduler state and telemetry counters.
    pub fn reset(&mut self) {
        *self = Self::new(self.config);
    }

    /// Advances the scheduler by one tick with **zero heap allocations** (`< 0.5 µs/tick`).
    #[inline]
    pub fn tick(&mut self, signals: SchedulerSignals) -> ScheduleDecision {
        let now = signals.now_us;
        let prev_tier = self.tier;

        if !self.initialized {
            self.initialized = true;
            self.start_us = now;
            self.last_tick_us = now;
            self.last_capture_us = now;
            self.next_capture_us = now;
            self.clean_since_us = now;
            self.tier_entered_us = now;
            self.last_high_signal_us = now;
        }

        let dt_us = now.saturating_sub(self.last_tick_us);
        self.tier_time_us[prev_tier.index()] =
            self.tier_time_us[prev_tier.index()].saturating_add(dt_us);
        self.last_tick_us = now;
        self.total_ticks = self.total_ticks.saturating_add(1);

        let dirty = signals.dirty_ratio.clamp(0.0, 1.0);

        // Smooth exponential dirty-ratio envelope: instant attack on new motion,
        // smooth exponential decay during calm periods (fast rational approximation
        // avoiding costly transcendental calls on every tick).
        if dirty > self.smoothed_dirty {
            self.smoothed_dirty = dirty;
        } else if dt_us > 0 {
            let decay = 1.0 / (1.0 + (dt_us as f32) / (self.config.decay_tau_us as f32));
            self.smoothed_dirty *= decay;
            if self.smoothed_dirty < 1e-4 {
                self.smoothed_dirty = 0.0;
            }
        }

        // Extend post-click/action verification burst window when an action triggers
        // or ActionVerifier observes an active transition.
        let action_burst = signals.action_triggered
            || matches!(
                signals.action_outcome,
                Some(
                    ActionOutcome::ConfirmedLocal
                        | ActionOutcome::ConfirmedGlobal
                        | ActionOutcome::Uncertain
                )
            );
        if action_burst {
            self.post_action_until_us = self
                .post_action_until_us
                .max(now.saturating_add(self.config.post_action_burst_us));
        }
        let in_post_action_window = now < self.post_action_until_us;

        // Track continuous 0% dirty time for Idle qualification (`>= 2.0 s`).
        let any_activity = dirty > 0.0
            || signals.macro_active
            || action_burst
            || in_post_action_window
            || signals.human_active
            || signals.voice_vision_active
            || signals.preempt_state == PreemptState::AgentExecuting;
        if any_activity {
            self.clean_since_us = now;
        }

        // Determine instantaneous target tier from live signals.
        let (raw_tier, raw_reason) = self.classify_raw_tier(
            now,
            dirty,
            prev_tier,
            action_burst,
            in_post_action_window,
            signals,
        );

        let mut wake_now = false;
        let mut new_tier = prev_tier;
        let new_reason;

        if raw_tier > prev_tier {
            // Instant 0 ms upgrade on motion, popup, human activity, macro, or action trigger.
            new_tier = raw_tier;
            new_reason = raw_reason;
            self.tier_entered_us = now;
            self.last_high_signal_us = now;
            self.tier_transitions = self.tier_transitions.saturating_add(1);
            if new_tier == CaptureTier::Burst {
                self.burst_capture_seen = false;
            }
            // Anti-chatter backoff: if we escalated right after downgrading, extend
            // cool-down exponentially (up to 4×) so oscillating workloads never chatter.
            if self.last_downgrade_us > 0
                && now.saturating_sub(self.last_downgrade_us) < self.config.chatter_window_us
            {
                self.chatter_shift = (self.chatter_shift + 1).min(self.config.max_chatter_shift);
            }
            // Immediate wake-up on upgrade into Burst or whenever elapsed time already
            // exceeds the new faster tier's period.
            if new_tier == CaptureTier::Burst
                || action_burst
                || now.saturating_sub(self.last_capture_us) >= new_tier.interval_us()
            {
                wake_now = true;
            }
        } else if raw_tier == prev_tier {
            self.last_high_signal_us = now;
            new_reason = raw_reason;
            if action_burst {
                wake_now = true;
            }
            // Slowly relax anti-chatter exponent when steady in a tier.
            if self.chatter_shift > 0
                && now.saturating_sub(self.tier_entered_us) >= self.config.chatter_window_us
            {
                self.chatter_shift -= 1;
                self.tier_entered_us = now;
            }
        } else {
            // Stepwise smooth exponential cool-down when descending tiers.
            let hold_us = self.cooldown_duration_us(prev_tier);
            let quiet_elapsed = now.saturating_sub(self.last_high_signal_us);
            let clean_elapsed = now.saturating_sub(self.clean_since_us);
            let can_step_down = match prev_tier {
                CaptureTier::Burst => quiet_elapsed >= hold_us && !in_post_action_window,
                CaptureTier::Interactive => quiet_elapsed >= hold_us,
                CaptureTier::Watch => clean_elapsed >= self.config.idle_enter_us,
                CaptureTier::Idle => false,
            };

            if can_step_down {
                new_tier = prev_tier.step_down();
                new_reason = if new_tier == CaptureTier::Idle {
                    ScheduleReason::IdleTimeout
                } else {
                    raw_reason
                };
                self.tier_entered_us = now;
                self.last_high_signal_us = now;
                self.last_downgrade_us = now;
                self.tier_transitions = self.tier_transitions.saturating_add(1);
                if prev_tier == CaptureTier::Burst {
                    self.burst_capture_seen = false;
                }
            } else {
                new_reason = ScheduleReason::HysteresisHold;
            }
        }

        self.tier = new_tier;
        self.reason = new_reason;

        let interval_us = new_tier.interval_us();
        if wake_now {
            self.next_capture_us = now;
        } else if new_tier > prev_tier {
            let tighter = self.last_capture_us.saturating_add(interval_us);
            if tighter < self.next_capture_us {
                self.next_capture_us = tighter;
            }
        }

        let urgent_trigger = action_burst
            || (signals.macro_active && prev_tier != CaptureTier::Burst)
            || (dirty > self.config.interactive_max_dirty && prev_tier != CaptureTier::Burst);
        if urgent_trigger {
            let react_us = self.next_capture_us.saturating_sub(now);
            if react_us > self.worst_reaction_latency_us {
                self.worst_reaction_latency_us = react_us;
            }
        }

        let should_capture = now >= self.next_capture_us;
        if should_capture {
            if new_tier == CaptureTier::Burst {
                if self.burst_capture_seen {
                    let cadence_us = now.saturating_sub(self.last_burst_capture_us);
                    if cadence_us > self.worst_burst_cadence_us {
                        self.worst_burst_cadence_us = cadence_us;
                    }
                }
                self.burst_capture_seen = true;
                self.last_burst_capture_us = now;
            }
            self.last_capture_us = now;
            self.next_capture_us = now.saturating_add(interval_us);
            self.captures_executed = self.captures_executed.saturating_add(1);
            self.tier_captures[new_tier.index()] =
                self.tier_captures[new_tier.index()].saturating_add(1);
        } else {
            self.captures_skipped = self.captures_skipped.saturating_add(1);
        }

        ScheduleDecision {
            tier: new_tier,
            prev_tier,
            should_capture,
            interval_us,
            target_hz: new_tier.target_hz(),
            next_capture_us: self.next_capture_us,
            reason: new_reason,
        }
    }

    #[inline]
    fn classify_raw_tier(
        &self,
        now: u64,
        dirty: f32,
        prev_tier: CaptureTier,
        action_burst: bool,
        in_post_action_window: bool,
        signals: SchedulerSignals,
    ) -> (CaptureTier, ScheduleReason) {
        if signals.macro_active || signals.preempt_state == PreemptState::AgentExecuting {
            return (CaptureTier::Burst, ScheduleReason::MacroVerification);
        }
        if action_burst || in_post_action_window {
            return (CaptureTier::Burst, ScheduleReason::PostActionWindow);
        }
        if dirty > self.config.interactive_max_dirty {
            return (CaptureTier::Burst, ScheduleReason::RapidTransition);
        }
        if self.config.wake_burst_on_any_idle_dirty && prev_tier == CaptureTier::Idle && dirty > 0.0
        {
            return (CaptureTier::Burst, ScheduleReason::RapidTransition);
        }
        if dirty > self.config.watch_max_dirty {
            return (CaptureTier::Interactive, ScheduleReason::InteractiveMotion);
        }
        if signals.human_active || signals.preempt_state == PreemptState::PreemptedByUser {
            return (CaptureTier::Interactive, ScheduleReason::HumanActivity);
        }
        if signals.voice_vision_active {
            return (CaptureTier::Interactive, ScheduleReason::VoiceVisionQuery);
        }
        if dirty > 0.0 {
            return (CaptureTier::Watch, ScheduleReason::AmbientMotion);
        }
        let clean_elapsed = now.saturating_sub(self.clean_since_us);
        if clean_elapsed >= self.config.idle_enter_us {
            (CaptureTier::Idle, ScheduleReason::IdleTimeout)
        } else {
            (CaptureTier::Watch, ScheduleReason::AmbientMotion)
        }
    }

    #[inline]
    fn cooldown_duration_us(&self, from: CaptureTier) -> u64 {
        let base = match from {
            CaptureTier::Burst => self.config.burst_cooldown_us,
            CaptureTier::Interactive => self.config.interactive_cooldown_us,
            CaptureTier::Watch => self.config.watch_cooldown_us,
            CaptureTier::Idle => 0,
        };
        // Exponential backoff multiplier (`1×`, `2×`, `4×`) for chatter suppression
        // on elevated tiers; `Watch -> Idle` stays anchored at `idle_enter_us` (`2.0 s`).
        if matches!(from, CaptureTier::Burst | CaptureTier::Interactive) {
            base.saturating_mul(1u64 << self.chatter_shift)
        } else {
            base
        }
    }

    /// Returns a zero-allocation frame budget & cadence telemetry snapshot.
    pub fn telemetry(&self) -> SchedulerTelemetry {
        let elapsed_us = self.last_tick_us.saturating_sub(self.start_us);
        let baseline_60hz_captures = if !self.initialized {
            0
        } else {
            (elapsed_us / BURST_INTERVAL_US)
                .saturating_add(1)
                .max(self.captures_executed)
        };
        let captures_saved_pct = if baseline_60hz_captures > 0 {
            let ratio = (self.captures_executed as f64) / (baseline_60hz_captures as f64);
            ((1.0 - ratio).clamp(0.0, 1.0)) * 100.0
        } else {
            0.0
        };
        let effective_mean_hz = if elapsed_us > 0 {
            (self.captures_executed as f64) / (elapsed_us as f64 / 1_000_000.0)
        } else if self.captures_executed > 0 {
            self.tier.target_hz() as f64
        } else {
            0.0
        };

        SchedulerTelemetry {
            total_ticks: self.total_ticks,
            captures_executed: self.captures_executed,
            captures_skipped: self.captures_skipped,
            baseline_60hz_captures,
            captures_saved_pct,
            effective_mean_hz,
            elapsed_us,
            worst_reaction_latency_us: self.worst_reaction_latency_us,
            worst_burst_cadence_us: self.worst_burst_cadence_us,
            tier_transitions: self.tier_transitions,
            tier_time_us: self.tier_time_us,
            tier_captures: self.tier_captures,
        }
    }
}
