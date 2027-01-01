//! Acoustic-semantic backchannel vs true barge-in classifier for full-duplex speech.
//!
//! Real human-grade full-duplex dialogue must separate:
//! - **Acoustic transients** (desk thumps, keyboard clicks, fan gusts, coughs,
//!   and residual speaker echo bursts) -> [`BargeInDecision::Ignore`].
//! - **Natural backchannels** (`"yeah"`, `"uh-huh"`, `"mm-hmm"`, `"okay"`,
//!   `"right"`, `"sure"`, `"got it"`, brief `< 320 ms` low/moderate-energy
//!   acknowledgements, laughs/sighs) -> [`BargeInDecision::Duck`] (`-4.0 dB`
//!   smooth TTS attenuation without cutting off Hanzo mid-sentence).
//! - **True interruptions / barge-ins** (`"stop"`, `"wait"`, `"hold on"`, `"no"`,
//!   `"actually..."`, `"pause"`, `"cancel"`, multi-word commands, soft-spoken
//!   corrections, or sustained speech `>= 380 ms`) -> [`BargeInDecision::Interrupt`]
//!   triggering immediate (`< 5 ms`) TTS stop and turn handover.
//!
//! Hot-path guarantee: [`BargeInController::tick_acoustic`] performs **zero heap
//! allocations** and executes in `< 1 µs/tick` (well below the `< 5 µs/tick` budget).
//! Incremental streaming ASR partials are normalized via [`TranscriptRepairer`].

mod lexicon;
#[cfg(test)]
mod tests;

use lexicon::{
    clean_word, has_redirect_intent, has_stop_command, is_command_intent,
    is_pure_backchannel_utterance,
};
use serde::{Deserialize, Serialize};

use crate::repair::TranscriptRepairer;

/// Default TTS duck attenuation (dB) applied during listener backchannels.
pub const DEFAULT_DUCK_GAIN_DB: f32 = -4.0;

/// Reason a true full-duplex interruption was triggered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterruptReason {
    /// Imperative stop/wait/pause/cancel cue (`"stop"`, `"wait"`, `"hold on"`, `"cancel"`).
    StopCommand,
    /// Mid-sentence correction, negation, or redirect (`"no"`, `"actually..."`, `"not that"`).
    RedirectIntent,
    /// Multi-word or imperative user command / question intent (`"open settings"`, `"what about..."`).
    CommandIntent,
    /// Sustained human speech (`>= 380 ms`) while TTS is active.
    SustainedSpeech,
    /// High-energy double-talk vocalization decisively overriding TTS playback.
    HighEnergySpeech,
}

/// Output decision of [`BargeInController`] on every acoustic tick or ASR partial update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BargeInDecision {
    /// Acoustic transient, residual speaker echo, silence, or non-speech spike.
    #[default]
    Ignore,
    /// Active listener backchannel — smoothly duck TTS by `gain_db` (e.g. `-4.0 dB`)
    /// without cutting off Hanzo mid-sentence.
    Duck { gain_db: f32 },
    /// True user barge-in — trigger immediate `< 5 ms` TTS stop and transition to user turn.
    Interrupt { reason: InterruptReason },
}

impl BargeInDecision {
    #[inline]
    pub const fn is_interrupt(self) -> bool {
        matches!(self, Self::Interrupt { .. })
    }

    #[inline]
    pub const fn is_duck(self) -> bool {
        matches!(self, Self::Duck { .. })
    }

    #[inline]
    pub const fn is_ignore(self) -> bool {
        matches!(self, Self::Ignore)
    }

    /// Target TTS gain offset in dB (`0.0` for `Ignore`, `gain_db` for `Duck`, `-96.0` for `Interrupt`).
    #[inline]
    pub const fn target_gain_db(self) -> f32 {
        match self {
            Self::Ignore => 0.0,
            Self::Duck { gain_db } => gain_db,
            Self::Interrupt { .. } => -96.0,
        }
    }
}

/// Semantic category assigned to an incremental streaming ASR partial transcript.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticClass {
    #[default]
    Empty,
    /// Partial transcript overlaps Hanzo's own active TTS utterance (residual echo).
    EchoOnly,
    /// Pure listener acknowledgement (`"mm-hmm"`, `"yeah"`, `"uh-huh"`, `"okay"`, `"got it"`).
    Backchannel,
    /// Explicit imperative stop / pause / cancel / wait phrase.
    StopCommand,
    /// Mid-sentence correction, negation, or redirect cue.
    RedirectIntent,
    /// Substantive multi-word or imperative command intent.
    CommandIntent,
    /// Incomplete or ambiguous vocalization awaiting more tokens or acoustic duration.
    Ambiguous,
}

/// Per-frame acoustic feature snapshot fed into [`BargeInController::tick_acoustic`].
///
/// Strictly `Copy` with zero heap allocations.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AcousticTick {
    /// VAD speech probability in `[0.0, 1.0]`.
    pub vad_prob: f32,
    /// Frame step duration in milliseconds (typically `10`, `20`, or `32` ms).
    pub frame_ms: u32,
    /// Optional cumulative speech duration in ms. When `0`, [`BargeInController`]
    /// accumulates active speech duration automatically from `frame_ms`.
    pub speech_duration_ms: u32,
    /// Frame RMS energy in dB above the local room noise floor.
    pub rms_db_above_noise: f32,
    /// True when AEC double-talk detection (`NlmsAec::is_double_talk`) sees near-end voice.
    pub aec_double_talk: bool,
    /// Non-speech cough / click / broadband gust score in `[0.0, 1.0]` derived from
    /// zero-crossing rate and crest factor.
    pub zcr_cough_like: f32,
}

impl AcousticTick {
    /// Extracts zero-allocation acoustic cues directly from a 16 kHz PCM frame.
    #[inline]
    pub fn from_audio_frame(
        frame: &[f32],
        vad_prob: f32,
        noise_floor_rms: f32,
        aec_double_talk: bool,
        frame_ms: u32,
    ) -> Self {
        if frame.is_empty() {
            return Self {
                vad_prob: vad_prob.clamp(0.0, 1.0),
                frame_ms,
                speech_duration_ms: 0,
                rms_db_above_noise: 0.0,
                aec_double_talk,
                zcr_cough_like: 0.0,
            };
        }

        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        let mut crossings = 0u32;
        let mut prev = frame[0];
        for &s in frame {
            sum_sq += s * s;
            let a = s.abs();
            if a > peak {
                peak = a;
            }
            if (s >= 0.0) != (prev >= 0.0) {
                crossings += 1;
            }
            prev = s;
        }
        let rms = (sum_sq / frame.len() as f32).sqrt();
        let floor = noise_floor_rms.max(1e-5);
        let rms_db_above_noise = (20.0 * (rms.max(1e-7) / floor).log10()).clamp(-20.0, 60.0);

        let zcr = if frame.len() > 1 {
            crossings as f32 / (frame.len() - 1) as f32
        } else {
            0.0
        };
        let crest = peak / rms.max(1e-6);
        let zcr_score = ((zcr - 0.24) / 0.26).clamp(0.0, 1.0);
        let crest_score = ((crest - 6.0) / 5.0).clamp(0.0, 1.0);
        let zcr_cough_like = (0.7 * zcr_score + 0.3 * crest_score)
            .max(zcr_score)
            .clamp(0.0, 1.0);

        Self {
            vad_prob: vad_prob.clamp(0.0, 1.0),
            frame_ms,
            speech_duration_ms: 0,
            rms_db_above_noise,
            aec_double_talk,
            zcr_cough_like,
        }
    }
}

/// Tunable thresholds for [`BargeInController`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BargeInConfig {
    /// TTS duck attenuation applied during listener backchannels (default `-4.0 dB`).
    pub duck_gain_db: f32,
    /// Minimum active voiced duration (ms) before even ducking, rejecting brief clicks/thumps.
    pub min_voice_onset_ms: u32,
    /// Maximum acoustic duration (ms) for an unlabelled backchannel vocalization (`< 320 ms`).
    pub backchannel_max_ms: u32,
    /// Maximum duration (ms) allowed when ASR explicitly confirms a pure backchannel phrase.
    pub backchannel_semantic_max_ms: u32,
    /// Sustained speech duration (ms) that triggers a true acoustic barge-in (`>= 380 ms`).
    pub sustained_speech_ms: u32,
    /// Minimum VAD speech probability for voiced speech consideration.
    pub vad_min_prob: f32,
    /// Cough / click / broadband gust threshold above which acoustic frames are rejected.
    pub cough_zcr_threshold: f32,
    /// Minimum SNR (dB above noise floor) required to count as audible near-end voice.
    pub min_speech_snr_db: f32,
    /// High-energy SNR (dB above noise floor) for accelerated double-talk barge-in.
    pub high_energy_snr_db: f32,
    /// Minimum speech duration (ms) before high-energy acoustic barge-in triggers.
    pub high_energy_min_ms: u32,
    /// SNR (dB) required to override `!aec_double_talk` echo rejection when no semantic cue exists.
    pub echo_override_snr_db: f32,
    /// Silence hangover (ms) before resetting the speech accumulator and releasing ducking.
    pub silence_reset_ms: u32,
    /// Per-tick exponential attack coefficient for [`BargeInController::smoothed_gain_db`].
    pub duck_attack_alpha: f32,
    /// Per-tick exponential release coefficient for [`BargeInController::smoothed_gain_db`].
    pub duck_release_alpha: f32,
}

impl Default for BargeInConfig {
    fn default() -> Self {
        Self {
            duck_gain_db: DEFAULT_DUCK_GAIN_DB,
            min_voice_onset_ms: 60,
            backchannel_max_ms: 320,
            backchannel_semantic_max_ms: 680,
            sustained_speech_ms: 380,
            vad_min_prob: 0.48,
            cough_zcr_threshold: 0.62,
            min_speech_snr_db: 3.0,
            high_energy_snr_db: 19.0,
            high_energy_min_ms: 240,
            echo_override_snr_db: 15.0,
            silence_reset_ms: 180,
            duck_attack_alpha: 0.55,
            duck_release_alpha: 0.25,
        }
    }
}

impl BargeInConfig {
    #[inline]
    fn normalized(mut self) -> Self {
        self.duck_gain_db = self.duck_gain_db.clamp(-24.0, 0.0);
        self.min_voice_onset_ms = self.min_voice_onset_ms.clamp(10, 200);
        self.backchannel_max_ms = self.backchannel_max_ms.max(self.min_voice_onset_ms);
        self.sustained_speech_ms = self.sustained_speech_ms.max(self.backchannel_max_ms);
        self.backchannel_semantic_max_ms = self
            .backchannel_semantic_max_ms
            .max(self.sustained_speech_ms);
        self.vad_min_prob = self.vad_min_prob.clamp(0.1, 0.95);
        self.cough_zcr_threshold = self.cough_zcr_threshold.clamp(0.2, 1.0);
        self.duck_attack_alpha = self.duck_attack_alpha.clamp(0.05, 1.0);
        self.duck_release_alpha = self.duck_release_alpha.clamp(0.05, 1.0);
        self
    }
}

/// Acoustic-semantic full-duplex backchannel vs true barge-in controller.
#[derive(Clone, Debug)]
pub struct BargeInController {
    config: BargeInConfig,
    repairer: TranscriptRepairer,
    tts_speaking: bool,
    speech_ms: u32,
    silence_ms: u32,
    peak_snr_db: f32,
    last_double_talk: bool,
    semantic_class: SemanticClass,
    last_decision: BargeInDecision,
    smoothed_gain_db: f32,
    interrupted: bool,
    last_partial_hash: u64,
    last_partial_len: usize,
    tts_words: Vec<String>,
}

impl Default for BargeInController {
    fn default() -> Self {
        Self::new()
    }
}

impl BargeInController {
    /// Creates a new controller armed for full-duplex monitoring with default settings.
    pub fn new() -> Self {
        Self::with_config(BargeInConfig::default())
    }

    pub fn with_config(config: BargeInConfig) -> Self {
        Self {
            config: config.normalized(),
            repairer: TranscriptRepairer::new(),
            tts_speaking: true,
            speech_ms: 0,
            silence_ms: 0,
            peak_snr_db: 0.0,
            last_double_talk: false,
            semantic_class: SemanticClass::Empty,
            last_decision: BargeInDecision::Ignore,
            smoothed_gain_db: 0.0,
            interrupted: false,
            last_partial_hash: 0,
            last_partial_len: 0,
            tts_words: Vec::new(),
        }
    }

    #[inline]
    pub fn config(&self) -> BargeInConfig {
        self.config
    }

    #[inline]
    pub fn repairer(&self) -> &TranscriptRepairer {
        &self.repairer
    }

    #[inline]
    pub fn repairer_mut(&mut self) -> &mut TranscriptRepairer {
        &mut self.repairer
    }

    /// Injects user app/contact names into the internal [`TranscriptRepairer`].
    pub fn set_bias_terms<I, S>(&mut self, terms: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.repairer.set_bias_terms(terms);
    }

    /// Arms or disarms barge-in classification according to active TTS playback state.
    pub fn set_tts_speaking(&mut self, speaking: bool) {
        if self.tts_speaking != speaking {
            self.tts_speaking = speaking;
            self.reset_utterance_state();
        }
    }

    #[inline]
    pub fn tts_speaking(&self) -> bool {
        self.tts_speaking
    }

    /// Registers the active assistant TTS text for semantic echo suppression.
    pub fn set_tts_utterance(&mut self, text: &str) {
        self.tts_words.clear();
        for tok in text.split_whitespace() {
            let cleaned = clean_word(tok);
            if !cleaned.is_empty() {
                self.tts_words.push(cleaned);
            }
        }
    }

    /// Resets per-interruption accumulators and semantic state for a fresh turn.
    pub fn reset(&mut self) {
        self.reset_utterance_state();
        self.tts_words.clear();
    }

    #[inline]
    fn reset_utterance_state(&mut self) {
        self.speech_ms = 0;
        self.silence_ms = 0;
        self.peak_snr_db = 0.0;
        self.last_double_talk = false;
        self.semantic_class = SemanticClass::Empty;
        self.last_decision = BargeInDecision::Ignore;
        self.smoothed_gain_db = 0.0;
        self.interrupted = false;
        self.last_partial_hash = 0;
        self.last_partial_len = 0;
    }

    #[inline]
    pub fn last_decision(&self) -> BargeInDecision {
        self.last_decision
    }

    #[inline]
    pub fn semantic_class(&self) -> SemanticClass {
        self.semantic_class
    }

    #[inline]
    pub fn speech_ms(&self) -> u32 {
        self.speech_ms
    }

    /// Click-free exponentially smoothed TTS gain attenuation in dB (`0.0` to `-4.0 dB`).
    #[inline]
    pub fn smoothed_gain_db(&self) -> f32 {
        self.smoothed_gain_db
    }

    /// Applies the current smoothed ducking attenuation directly to a TTS PCM slice in place.
    #[inline]
    pub fn apply_tts_gain(&self, samples: &mut [f32]) {
        if self.smoothed_gain_db >= -0.01 {
            return;
        }
        let linear = 10.0f32.powf(self.smoothed_gain_db / 20.0);
        for s in samples {
            *s *= linear;
        }
    }

    /// Evaluates one acoustic tick with **zero heap allocations** (`< 1 µs/tick`).
    #[inline]
    pub fn tick_acoustic(&mut self, tick: AcousticTick) -> BargeInDecision {
        if !self.tts_speaking {
            self.update_gain_envelope(0.0);
            self.last_decision = BargeInDecision::Ignore;
            return BargeInDecision::Ignore;
        }

        if self.interrupted {
            return self.last_decision;
        }

        let cfg = self.config;
        let step_ms = if tick.frame_ms == 0 { 10 } else { tick.frame_ms };
        self.last_double_talk = tick.aec_double_talk;

        // 1. Semantic interrupt already confirmed on an earlier partial token.
        if let Some(reason) = semantic_interrupt_reason(self.semantic_class) {
            return self.commit_interrupt(reason);
        }

        // 2. Reject non-speech coughs, clicks, desk thumps, and broadband fan gusts.
        let cough_like = tick.zcr_cough_like >= cfg.cough_zcr_threshold;
        let voiced_vad = tick.vad_prob >= cfg.vad_min_prob;
        let audible_snr = tick.rms_db_above_noise >= cfg.min_speech_snr_db;
        let near_end_confirmed = tick.aec_double_talk
            || (tick.rms_db_above_noise >= cfg.echo_override_snr_db && tick.vad_prob >= 0.85)
            || self.semantic_class == SemanticClass::Backchannel;

        if cough_like || !voiced_vad || !audible_snr || !near_end_confirmed {
            self.silence_ms = self.silence_ms.saturating_add(step_ms);
            if self.silence_ms >= cfg.silence_reset_ms {
                self.speech_ms = 0;
                self.peak_snr_db = 0.0;
                self.semantic_class = SemanticClass::Empty;
                self.last_partial_hash = 0;
                self.last_partial_len = 0;
                self.update_gain_envelope(0.0);
                self.last_decision = BargeInDecision::Ignore;
                return BargeInDecision::Ignore;
            }
            // Hold brief ducking envelope through natural inter-syllable micro-pauses
            // (e.g. "mm-hmm", "uh-huh") without advancing speech duration.
            if self.last_decision.is_duck() && !cough_like {
                self.update_gain_envelope(cfg.duck_gain_db);
                return self.last_decision;
            }
            self.update_gain_envelope(0.0);
            self.last_decision = BargeInDecision::Ignore;
            return BargeInDecision::Ignore;
        }

        // 3. Valid near-end voiced speech tick.
        self.silence_ms = 0;
        if tick.speech_duration_ms > 0 {
            self.speech_ms = tick.speech_duration_ms;
        } else {
            self.speech_ms = self.speech_ms.saturating_add(step_ms);
        }
        if tick.rms_db_above_noise > self.peak_snr_db {
            self.peak_snr_db = tick.rms_db_above_noise;
        }

        // 4. Onset debounce rejects < 60 ms acoustic spikes before ducking.
        if self.speech_ms < cfg.min_voice_onset_ms
            && self.semantic_class != SemanticClass::Backchannel
        {
            self.update_gain_envelope(0.0);
            self.last_decision = BargeInDecision::Ignore;
            return BargeInDecision::Ignore;
        }

        // 5. Confirmed pure backchannel keeps TTS smoothly ducked unless drawn out
        //    beyond `backchannel_semantic_max_ms`.
        if self.semantic_class == SemanticClass::Backchannel {
            if self.speech_ms >= cfg.backchannel_semantic_max_ms {
                return self.commit_interrupt(InterruptReason::SustainedSpeech);
            }
            return self.commit_duck();
        }

        // 6. High-energy commanding double-talk speech overrides TTS rapidly.
        if tick.aec_double_talk
            && tick.vad_prob >= 0.80
            && self.peak_snr_db >= cfg.high_energy_snr_db
            && self.speech_ms >= cfg.high_energy_min_ms
            && tick.zcr_cough_like < 0.45
        {
            return self.commit_interrupt(InterruptReason::HighEnergySpeech);
        }

        // 7. Sustained speech (`>= 380 ms`) is a true barge-in.
        if self.speech_ms >= cfg.sustained_speech_ms {
            return self.commit_interrupt(InterruptReason::SustainedSpeech);
        }

        // 8. Brief/moderate vocalization (`< 380 ms`) — smoothly duck TTS by `-4 dB`
        //    so natural backchannels never chop Hanzo mid-sentence.
        self.commit_duck()
    }

    /// Feeds an incremental streaming ASR partial transcript, normalizing it with
    /// the controller's built-in [`TranscriptRepairer`], and immediately returns
    /// the updated [`BargeInDecision`].
    pub fn update_partial_transcript(&mut self, partial: &str) -> BargeInDecision {
        if !self.tts_speaking {
            self.last_decision = BargeInDecision::Ignore;
            return BargeInDecision::Ignore;
        }
        if self.interrupted {
            return self.last_decision;
        }
        let h = fnv1a_64(partial.as_bytes());
        if h == self.last_partial_hash && partial.len() == self.last_partial_len {
            return self.last_decision;
        }
        self.last_partial_hash = h;
        self.last_partial_len = partial.len();

        let repaired = self.repairer.repair_text(partial);
        self.apply_normalized_partial(&repaired)
    }

    /// Feeds an incremental streaming ASR partial transcript normalized with a
    /// caller-owned [`TranscriptRepairer`] (e.g. `Core`'s bias-loaded repairer).
    pub fn update_partial_transcript_with(
        &mut self,
        partial: &str,
        repairer: &TranscriptRepairer,
    ) -> BargeInDecision {
        if !self.tts_speaking {
            self.last_decision = BargeInDecision::Ignore;
            return BargeInDecision::Ignore;
        }
        if self.interrupted {
            return self.last_decision;
        }
        let h = fnv1a_64(partial.as_bytes());
        if h == self.last_partial_hash && partial.len() == self.last_partial_len {
            return self.last_decision;
        }
        self.last_partial_hash = h;
        self.last_partial_len = partial.len();

        let repaired = repairer.repair_text(partial);
        self.apply_normalized_partial(&repaired)
    }

    /// Convenience helper combining an acoustic tick and an optional ASR partial update.
    pub fn tick_with_partial(
        &mut self,
        tick: AcousticTick,
        partial: Option<&str>,
    ) -> BargeInDecision {
        let acoustic = self.tick_acoustic(tick);
        if acoustic.is_interrupt() {
            return acoustic;
        }
        if let Some(text) = partial.filter(|s| !s.trim().is_empty()) {
            return self.update_partial_transcript(text);
        }
        acoustic
    }

    /// Classifies a finalized or partial transcript using a caller-owned [`TranscriptRepairer`]
    /// without mutating controller timing state.
    pub fn classify_text_with(
        &self,
        text: &str,
        repairer: &TranscriptRepairer,
    ) -> SemanticClass {
        let repaired = repairer.repair_text(text);
        self.classify_normalized_text(&repaired, self.last_double_talk)
    }

    /// Classifies a transcript using the built-in [`TranscriptRepairer`].
    pub fn classify_text(&self, text: &str) -> SemanticClass {
        let repaired = self.repairer.repair_text(text);
        self.classify_normalized_text(&repaired, self.last_double_talk)
    }

    fn apply_normalized_partial(&mut self, repaired: &str) -> BargeInDecision {
        let class = self.classify_normalized_text(repaired, self.last_double_talk);
        self.semantic_class = class;
        match class {
            SemanticClass::StopCommand => self.commit_interrupt(InterruptReason::StopCommand),
            SemanticClass::RedirectIntent => self.commit_interrupt(InterruptReason::RedirectIntent),
            SemanticClass::CommandIntent => self.commit_interrupt(InterruptReason::CommandIntent),
            SemanticClass::Backchannel => {
                if self.speech_ms >= self.config.backchannel_semantic_max_ms {
                    self.commit_interrupt(InterruptReason::SustainedSpeech)
                } else {
                    self.commit_duck()
                }
            }
            SemanticClass::EchoOnly => {
                self.update_gain_envelope(0.0);
                self.last_decision = BargeInDecision::Ignore;
                BargeInDecision::Ignore
            }
            SemanticClass::Empty | SemanticClass::Ambiguous => self.last_decision,
        }
    }

    #[inline]
    fn commit_duck(&mut self) -> BargeInDecision {
        let gain_db = self.config.duck_gain_db;
        self.update_gain_envelope(gain_db);
        let decision = BargeInDecision::Duck { gain_db };
        self.last_decision = decision;
        decision
    }

    #[inline]
    fn commit_interrupt(&mut self, reason: InterruptReason) -> BargeInDecision {
        self.interrupted = true;
        self.smoothed_gain_db = -96.0;
        let decision = BargeInDecision::Interrupt { reason };
        self.last_decision = decision;
        decision
    }

    #[inline]
    fn update_gain_envelope(&mut self, target_db: f32) {
        let alpha = if target_db < self.smoothed_gain_db {
            self.config.duck_attack_alpha
        } else {
            self.config.duck_release_alpha
        };
        self.smoothed_gain_db += alpha * (target_db - self.smoothed_gain_db);
        if (self.smoothed_gain_db - target_db).abs() < 0.05 {
            self.smoothed_gain_db = target_db;
        }
    }

    fn classify_normalized_text(&self, text: &str, double_talk: bool) -> SemanticClass {
        let mut tokens: Vec<String> = Vec::with_capacity(8);
        for raw in text.split_whitespace() {
            let cleaned = clean_word(raw);
            if !cleaned.is_empty() {
                tokens.push(cleaned);
            }
        }
        if tokens.is_empty() {
            return SemanticClass::Empty;
        }

        // 1. Always honor explicit stop commands, even over residual TTS echo.
        if has_stop_command(&tokens) {
            return SemanticClass::StopCommand;
        }

        // 2. Suppress residual TTS self-echo when AEC reports no near-end double-talk.
        if !double_talk && self.matches_tts_echo(&tokens) {
            return SemanticClass::EchoOnly;
        }

        // 3. Recognize complete pure backchannel phrases (including "no worries" / "no problem")
        //    before generic negation rules.
        if is_pure_backchannel_utterance(&tokens) {
            return SemanticClass::Backchannel;
        }

        // 4. Mid-sentence redirects, negations, corrections, and interruptions.
        if has_redirect_intent(&tokens) {
            return SemanticClass::RedirectIntent;
        }

        // 5. Imperative single-word or multi-word command / question intents.
        if is_command_intent(&tokens) {
            return SemanticClass::CommandIntent;
        }

        // 6. Single filler / hesitation ("um", "uh", "er") waits for further tokens/duration.
        SemanticClass::Ambiguous
    }

    fn matches_tts_echo(&self, tokens: &[String]) -> bool {
        if self.tts_words.is_empty() || tokens.is_empty() {
            return false;
        }
        let matched = tokens
            .iter()
            .filter(|w| {
                self.tts_words.iter().any(|tw| {
                    let (short, long) = if w.len() < tw.len() {
                        (w.as_str(), tw.as_str())
                    } else {
                        (tw.as_str(), w.as_str())
                    };
                    short == long || (short.len() >= 4 && long.starts_with(short))
                })
            })
            .count();
        match tokens.len() {
            0 => false,
            1 | 2 => matched * 2 >= tokens.len(),
            n => matched * 3 >= n * 2,
        }
    }
}

#[inline]
const fn semantic_interrupt_reason(class: SemanticClass) -> Option<InterruptReason> {
    match class {
        SemanticClass::StopCommand => Some(InterruptReason::StopCommand),
        SemanticClass::RedirectIntent => Some(InterruptReason::RedirectIntent),
        SemanticClass::CommandIntent => Some(InterruptReason::CommandIntent),
        _ => None,
    }
}

#[inline]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
