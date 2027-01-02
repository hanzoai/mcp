//! Pure state machine (`Core`) for voice turn-taking, AEC, spectral fan-noise
//! suppression, wake gating, and partial/final transcription scheduling.

use std::time::{Duration, Instant};

use anyhow::Result;

use crate::{
    barge_in::{AcousticTick, BargeInController, BargeInDecision, SemanticClass},
    denoise::{DenoiseMode, SpectralDenoiser},
    echo::Echo,
    repair::TranscriptRepairer,
    turn::{PacingDecision, SemanticTurnPacer, Turn, Turns, FRAME, FRAME_MS},
    vad::Vad,
    wake::Wake,
    words::{
        answer, correct, filler_only, leading, plain, read, resolve_repair, stops, thinking_pause,
        unfinished, Correction, Question, Word,
    },
    Language, RATE,
};

use super::{Effect, Event, Job, STAYS};

/// How long after the wake phrase alone a request may follow.
const AWAKE: Duration = Duration::from_secs(8);
/// Words that leave a sentence open wait this long after their turn ends for
/// the rest to begin, and no longer than `HOLD` for it to be done.
const JOIN: Duration = Duration::from_millis(700);
/// Extended hesitation window when the speaker stops mid-thought or on a filler.
const THINKING_JOIN: Duration = Duration::from_millis(1200);
const HOLD: Duration = Duration::from_secs(8);
/// Speech is noticed this long after it begins.
const ONSET: Duration = Duration::from_millis(96);
/// Progressive partial transcripts emit roughly every 250 ms of active speech.
const GLANCE_STEP: usize = RATE as usize / 4;

struct Current {
    turn: u64,
    speech: u64,
    began: Instant,
    /// Heard at a pause and not yet thrown away.
    early: bool,
    /// The turn's words are wanted: the key, the wake phrase, a question,
    /// something running or being spoken.
    wanted: bool,
    woke: bool,
    /// Begun with the key down or just after the wake phrase.
    direct: bool,
    /// Begun while a reply played.
    over: bool,
    /// The turn this one began right after, whose words it may finish.
    follows: Option<u64>,
    /// Wanted for that reason alone.
    only: bool,
}

impl Current {
    /// Words nobody addressed to voice: only stop, yes and no are taken from
    /// them.
    fn overheard(&self, waiting: bool) -> bool {
        !self.direct && !self.woke && waiting
    }
}

#[derive(Default)]
struct Pending {
    turn: u64,
    text: Option<String>,
    ended: bool,
    began: Option<Instant>,
    woke: bool,
    overheard: bool,
    over: bool,
    direct: bool,
    follows: Option<u64>,
    only: bool,
    /// When the turn ended.
    stopped: Option<Instant>,
    /// Ended by letting the key go, so there is nothing more to wait for.
    keyed: bool,
}

/// A request whose words stop where no sentence does, waiting for the rest.
struct Half {
    turn: u64,
    text: String,
    /// When its last turn ended, and its first.
    ended: Instant,
    since: Instant,
    /// How long after `ended` to wait before emitting this fragment.
    wait: Duration,
}

pub struct Core {
    language: Language,
    vad: Vad,
    wake: Option<Wake>,
    turns: Turns,
    echo: Echo,
    denoiser: SpectralDenoiser,
    frame: Vec<f32>,
    /// The words of the last two replies, to know them if they are heard back.
    replies: Vec<Vec<String>>,
    /// The last blocks, to give the wake model the start of the phrase.
    lead: Vec<f32>,
    held: bool,
    speaking: bool,
    busy: bool,
    question: Option<Question>,
    awake: Option<Instant>,
    turn: u64,
    current: Option<Current>,
    pending: Vec<Pending>,
    half: Option<Half>,
    /// The last turn wanted and ended by itself, and when.
    last: Option<(u64, Instant)>,
    stay: Duration,
    alone: bool,
    corrections: Vec<Correction>,
    repairer: TranscriptRepairer,
    barge_in: BargeInController,
    backchannel_aware_barge_in: bool,
    barge_in_interrupted: bool,
    noise_floor_rms: f32,
    /// Words were last made faster than they were said.
    fast: bool,
    /// A `Glance` is under way, and how much sound it or one before it had.
    glancing: bool,
    glanced: usize,
}

fn words(text: &str) -> Vec<String> {
    plain(text)
        .split(' ')
        .map(String::from)
        .filter(|w| !w.is_empty())
        .collect()
}

/// What the recognizer is told to favour while voice waits for its phrase, so
/// it does not write "otto pilot" or "hands up" for our wake name.
pub const PHRASE: [&str; 4] = ["Hey Autopilot", "Autopilot", "Hey Hanzo", "Hanzo"];

/// "Autopilot", "Auto pilot", "Otto pilot", and legacy "Hanzo", "Hanso", "Han zo",
/// or without the h, as a French or Spanish speaker says it.
const NAMES: [&str; 7] = [
    "autopilot",
    "ottopilot",
    "anzo",
    "anso",
    "onzo",
    "andzo",
    "汉",
];

/// Whether the recognizer wrote our name at the start.
pub fn named(text: &str) -> bool {
    let start: String = words(text)
        .into_iter()
        .take(4)
        .map(|w| w.replace('-', ""))
        .collect();
    NAMES.iter().any(|name| start.contains(name))
}

/// Whether the utterance opens with our name, at most a greeting or a
/// hesitation before it: the name said alone, not one talked about.
pub(super) fn opens_with_name(text: &str) -> bool {
    const BEFORE: [&str; 11] = [
        "hey", "hay", "hi", "a", "um", "uh", "euh", "oh", "ok", "okay", "eh",
    ];
    let words: Vec<String> = words(text)
        .into_iter()
        .map(|w| w.replace('-', ""))
        .collect();
    let from = usize::from(words.first().is_some_and(|w| BEFORE.contains(&w.as_str())));
    let rest = &words[from..];
    let one = rest.first().cloned();
    let two = rest.get(..2).map(<[String]>::concat);
    [one, two].into_iter().flatten().any(|start| {
        NAMES.iter().any(|name| {
            start
                .find(name)
                .is_some_and(|at| start[..at].chars().count() <= 1)
        })
    })
}

/// The two halves of one sentence, the mark the recognizer closed the first
/// with taken out.
#[cfg(test)]
pub(super) fn joined(language: Language, first: &str, rest: &str) -> String {
    let first = first
        .trim_end()
        .trim_end_matches(['.', ',', ';', '…', '。', '，']);
    let space = if language == Language::Zh { "" } else { " " };
    format!("{first}{space}{rest}")
}

/// What the recognizer is told to favour, what is on the screen ahead of the
/// lasting names.
pub(super) fn hints(terms: &[String], names: &[String], wake: bool) -> Vec<String> {
    let phrase = PHRASE.iter().filter(|_| wake).map(|p| p.to_string());
    terms.iter().chain(names).cloned().chain(phrase).collect()
}

/// The request without the wake phrase in front of it.
pub(super) fn unphrased(text: &str) -> String {
    const GREETING: [&str; 11] = [
        "hey", "hay", "hi", "a", "um", "uh", "euh", "oh", "ok", "okay", "eh",
    ];
    let raw: Vec<&str> = text.split_whitespace().collect();
    if raw.is_empty() {
        return String::new();
    }
    let norm = |w: &str| plain(w).replace('-', "");
    let start = usize::from(
        raw.first()
            .is_some_and(|w| GREETING.contains(&norm(w).as_str())),
    );
    let rest = &raw[start..];
    let strip_len = if rest.len() >= 2 {
        let first = norm(rest[0]);
        let second = norm(rest[1]);
        let pair = format!("{first}{second}");
        if matches!(pair.as_str(), "autopilot" | "ottopilot")
            || (first == "han" && matches!(second.as_str(), "zo" | "so"))
        {
            Some(start + 2)
        } else {
            None
        }
    } else {
        None
    }
    .or_else(|| {
        let first = rest.first().map(|w| norm(w))?;
        if first == "autopilot"
            || first == "ottopilot"
            || first.starts_with("hanzo")
            || first.starts_with("hanso")
            || first.starts_with("honzo")
            || first.starts_with("handzo")
            || first == "anzo"
            || first == "anso"
            || first.starts_with("汉")
        {
            Some(start + 1)
        } else {
            None
        }
    });
    match strip_len {
        Some(i) => raw[i..].join(" "),
        None => text.trim().to_string(),
    }
}

impl Core {
    pub fn new(vad: Vad, wake: Option<Wake>, language: Language) -> Self {
        Core {
            language,
            vad,
            wake,
            turns: Turns::default(),
            echo: Echo::default(),
            denoiser: SpectralDenoiser::new(DenoiseMode::Balanced),
            frame: Vec::new(),
            replies: Vec::new(),
            lead: Vec::new(),
            held: false,
            speaking: false,
            busy: false,
            question: None,
            awake: None,
            turn: 0,
            current: None,
            pending: Vec::new(),
            half: None,
            last: None,
            stay: STAYS[1],
            alone: false,
            corrections: Vec::new(),
            repairer: TranscriptRepairer::new(),
            barge_in: BargeInController::new(),
            backchannel_aware_barge_in: false,
            barge_in_interrupted: false,
            noise_floor_rms: 0.002,
            fast: false,
            glancing: false,
            glanced: 0,
        }
    }

    /// Configures real-time spectral fan-noise suppression sensitivity (`Off`, `Balanced`, `Aggressive`).
    pub fn denoise(&mut self, mode: DenoiseMode) {
        self.denoiser.set_mode(mode);
    }

    /// Active spectral denoiser instance.
    pub fn denoiser(&self) -> &SpectralDenoiser {
        &self.denoiser
    }

    /// Active acoustic echo canceller instance.
    pub fn echo(&self) -> &Echo {
        &self.echo
    }

    /// Configures the semantic/prosody-aware end-of-turn pacer.
    pub fn set_turn_pacer(&mut self, pacer: SemanticTurnPacer) {
        self.turns.set_pacer(pacer);
    }

    /// Active semantic end-of-turn pacing decision for the in-progress turn, if any.
    pub fn active_turn_pacing(&self) -> Option<PacingDecision> {
        self.turns.active_pacing()
    }

    /// `Settings.stay`.
    pub fn stay(&mut self, stay: Duration) {
        self.stay = stay;
    }

    /// `Settings.alone`; the `Wake` given to `new` must match.
    pub fn alone(&mut self, alone: bool) {
        self.alone = alone;
    }

    /// `Settings.corrections`.
    pub fn corrections(&mut self, corrections: Vec<Correction>) {
        self.corrections = corrections;
    }

    /// Injects dynamic user app/contact names into the context-aware phonetic ASR repairer.
    pub fn set_bias_terms<I, S>(&mut self, terms: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.repairer.set_bias_terms(terms);
    }

    /// Active context-aware phonetic ASR transcript repairer.
    pub fn repairer(&self) -> &TranscriptRepairer {
        &self.repairer
    }

    /// Mutable reference to the active context-aware phonetic ASR transcript repairer.
    pub fn repairer_mut(&mut self) -> &mut TranscriptRepairer {
        &mut self.repairer
    }

    /// Enables or disables acoustic-semantic backchannel-aware barge-in gating.
    ///
    /// When `false` (default), any detected speech onset while speaking immediately
    /// emits `Effect::Quiet`. When `true`, [`BargeInController`] ducks TTS (`-4 dB`)
    /// on listener backchannels and emits `Effect::Quiet` only on true barge-ins.
    pub fn set_backchannel_aware_barge_in(&mut self, enabled: bool) {
        self.backchannel_aware_barge_in = enabled;
        self.barge_in.set_tts_speaking(self.speaking);
    }

    #[inline]
    pub fn backchannel_aware_barge_in(&self) -> bool {
        self.backchannel_aware_barge_in
    }

    /// Installs a custom-configured [`BargeInController`].
    pub fn set_barge_in_controller(&mut self, mut controller: BargeInController) {
        controller.set_tts_speaking(self.speaking);
        self.barge_in = controller;
    }

    #[inline]
    pub fn barge_in(&self) -> &BargeInController {
        &self.barge_in
    }

    #[inline]
    pub fn barge_in_mut(&mut self) -> &mut BargeInController {
        &mut self.barge_in
    }

    /// Most recent acoustic-semantic barge-in decision while TTS is active.
    #[inline]
    pub fn barge_in_decision(&self) -> BargeInDecision {
        self.barge_in.last_decision()
    }

    /// Current smoothed TTS ducking attenuation in dB (`0.0` normal, `-4.0` during backchannel).
    #[inline]
    pub fn tts_duck_gain_db(&self) -> f32 {
        self.barge_in.smoothed_gain_db()
    }

    /// Whether the last words were made faster than they were said, which is
    /// when words are read while a person speaks.
    pub fn pace(&mut self, fast: bool) {
        self.fast = fast;
    }

    /// Drops words waiting for the rest of their sentence.
    pub fn forget(&mut self) {
        self.half = None;
        self.last = None;
    }

    /// Whether something that began right after `turn` is still to come.
    fn following(&self, turn: u64) -> bool {
        let follows = Some(turn);
        self.current.as_ref().is_some_and(|c| c.follows == follows)
            || self.pending.iter().any(|p| p.follows == follows)
    }

    /// When `tick` has something to do, if ever.
    pub fn due(&self) -> Option<Instant> {
        let held = self.half.as_ref()?;
        Some(if self.following(held.turn) {
            held.since + HOLD
        } else {
            held.ended + held.wait + ONSET
        })
    }

    /// The time is `now`: words that waited long enough go as they are.
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.due().is_none_or(|at| now < at) {
            return effects;
        }
        let Some(held) = self.half.take() else {
            return effects;
        };
        // What is still coming is a request of its own.
        let follows = Some(held.turn);
        if let Some(current) = self.current.as_mut().filter(|c| c.follows == follows) {
            current.direct |= current.only;
            (current.follows, current.only) = (None, false);
        }
        for pending in self.pending.iter_mut().filter(|p| p.follows == follows) {
            pending.direct |= pending.only;
            pending.overheard &= !pending.only;
            (pending.follows, pending.only) = (None, false);
        }
        self.said(held.text, now, &mut effects);
        effects
    }

    /// Something is running that "stop" would end.
    pub fn busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    /// The speaker began or finished a reply.
    pub fn speaking(&mut self, speaking: bool) {
        self.speaking = speaking;
        self.barge_in_interrupted = false;
        self.barge_in.set_tts_speaking(speaking);
    }

    /// The person has been asked; a yes or no from now on answers it.
    pub fn asked(&mut self, step: u64, aloud: bool, now: Instant) {
        self.question = Some(Question {
            step,
            aloud,
            asked: now,
        });
    }

    pub fn unasked(&mut self) {
        self.question = None;
    }

    /// The words about to be spoken.
    pub fn reply(&mut self, text: &str) {
        if self.replies.len() == 2 {
            self.replies.remove(0);
        }
        self.replies.push(words(text));
        self.barge_in.set_tts_utterance(text);
    }

    /// Whether most of what was heard is what voice itself just said.
    fn own(&self, text: &str) -> bool {
        let heard = words(text);
        let known = heard
            .iter()
            .filter(|w| {
                self.replies.iter().flatten().any(|r| {
                    let (short, long) = if w.len() < r.len() {
                        (w.as_str(), r)
                    } else {
                        (r.as_str(), *w)
                    };
                    short == long || (short.len() >= 4 && long.starts_with(short))
                })
            })
            .count();
        match heard.len() {
            0 => false,
            1 | 2 => known * 2 >= heard.len(),
            n => known * 3 >= n * 2,
        }
    }

    /// Sound just played, so it can be taken out of what is heard.
    pub fn played(&mut self, sound: &[f32]) {
        self.echo.played(sound);
    }

    /// The key went down or came up.
    pub fn hold(&mut self, held: bool, now: Instant) -> Result<Vec<Effect>> {
        let mut effects = Vec::new();
        if held == self.held {
            return Ok(effects);
        }
        self.held = held;
        self.turns.hold(held);
        if held {
            self.forget();
            self.turns.clear();
            self.vad.reset();
            self.current = None;
            if self.speaking {
                effects.push(Effect::Quiet);
            }
        } else if let Some(Turn::Ended(sound)) = self.turns.finish() {
            self.end(sound, now, true, &mut effects)?;
        }
        Ok(effects)
    }

    /// Microphone sound at 16 kHz. Runs linear AEC first, then real-time
    /// spectral fan-noise suppression before Silero VAD and turn gating.
    pub fn sound(&mut self, sound: &[f32], now: Instant) -> Result<Vec<Effect>> {
        let aec_clean = self.echo.heard(sound);
        let clean = self.denoiser.process(&aec_clean);
        self.frame.extend(clean);
        let mut effects = Vec::new();
        while self.frame.len() >= FRAME {
            let frame: Vec<f32> = self.frame.drain(..FRAME).collect();
            self.block(&frame, now, &mut effects)?;
        }
        effects.extend(self.tick(now));
        Ok(effects)
    }

    #[inline]
    fn maybe_barge_in_quiet(&mut self, decision: BargeInDecision, effects: &mut Vec<Effect>) {
        if self.backchannel_aware_barge_in
            && decision.is_interrupt()
            && !self.barge_in_interrupted
        {
            self.barge_in_interrupted = true;
            effects.push(Effect::Quiet);
        }
    }

    fn block(&mut self, frame: &[f32], now: Instant, effects: &mut Vec<Effect>) -> Result<()> {
        let speech = self.vad.speech(frame)?;
        if speech < 0.25 && !frame.is_empty() {
            let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
            self.noise_floor_rms = (0.95 * self.noise_floor_rms + 0.05 * rms).max(5e-4);
        }
        if self.speaking {
            let tick = AcousticTick::from_audio_frame(
                frame,
                speech,
                self.noise_floor_rms,
                self.echo.double_talk(),
                FRAME_MS,
            );
            let decision = self.barge_in.tick_acoustic(tick);
            self.maybe_barge_in_quiet(decision, effects);
        }
        self.lead.extend_from_slice(frame);
        let excess = self.lead.len().saturating_sub(13 * FRAME);
        self.lead.drain(..excess);
        let turn = self.turns.push(frame, speech);
        let waiting = self.wake.is_some() && !self.held;
        match turn {
            Some(Turn::Started) => {
                self.turn += 1;
                if self.speaking && !self.backchannel_aware_barge_in {
                    effects.push(Effect::Quiet);
                }
                let awake = self.awake.is_some_and(|until| now < until);
                let addressed =
                    self.held || awake || self.speaking || self.busy || self.question.is_some();
                let began = now.checked_sub(ONSET).unwrap_or(now);
                let wait = self.half.as_ref().map_or(JOIN, |h| h.wait);
                let follows = self
                    .last
                    .filter(|&(_, ended)| began < ended + wait)
                    .map(|(turn, _)| turn);
                self.glanced = 0;
                self.current = Some(Current {
                    turn: self.turn,
                    speech: self.turn,
                    began,
                    early: false,
                    wanted: addressed || follows.is_some(),
                    follows,
                    only: !addressed,
                    woke: false,
                    direct: self.held || awake,
                    over: self.speaking && !self.held,
                });
                effects.push(Effect::Tell(Event::Started));
                if let Some(wake) = self.wake.as_mut().filter(|_| waiting) {
                    wake.reset()?;
                    if wake.hear(&self.lead)? {
                        self.woke(effects);
                    }
                }
            }
            other => {
                if waiting && self.current.as_ref().is_some_and(|c| !c.woke) {
                    if let Some(wake) = &mut self.wake {
                        if wake.hear(frame)? {
                            self.woke(effects);
                        }
                    }
                }
                match other {
                    Some(Turn::Paused(sound)) => {
                        if let Some(current) = self.current.as_mut().filter(|c| c.wanted) {
                            current.early = true;
                            let turn = current.turn;
                            self.pending.push(Pending {
                                turn,
                                overheard: current.overheard(self.wake.is_some()),
                                over: current.over,
                                direct: current.direct,
                                follows: current.follows,
                                only: current.only,
                                ..Pending::default()
                            });
                            let speech = current.speech;
                            effects.push(Effect::Transcribe(Job {
                                turn,
                                speech,
                                sound,
                            }));
                        }
                    }
                    Some(Turn::Resumed) => {
                        if let Some(current) = self.current.as_mut().filter(|c| c.early) {
                            current.early = false;
                            let turn = current.turn;
                            self.pending.retain(|p| p.turn != turn);
                            // A new number, so words still being made for the
                            // pause are never taken for what follows it.
                            self.turn += 1;
                            current.turn = self.turn;
                            effects.push(Effect::Tell(Event::Discard));
                        }
                    }
                    Some(Turn::Ended(sound)) => self.end(sound, now, false, effects)?,
                    _ => {}
                }
            }
        }
        self.look(effects);
        Ok(())
    }

    /// Asks for the words so far, every ~250 ms of speech after the last time.
    fn look(&mut self, effects: &mut Vec<Effect>) {
        if !self.fast || self.glancing {
            return;
        }
        let waiting = self.wake.is_some();
        let Some(current) = self.current.as_ref().filter(|c| {
            c.wanted
                && !c.only
                && !c.early
                && (!c.over || self.backchannel_aware_barge_in)
                && !c.overheard(waiting)
        }) else {
            return;
        };
        let sound = self.turns.sound();
        if sound.len() < self.glanced + GLANCE_STEP {
            return;
        }
        self.glanced = sound.len();
        self.glancing = true;
        effects.push(Effect::Glance(Job {
            turn: current.turn,
            speech: current.speech,
            sound: sound.to_vec(),
        }));
    }

    /// The words of a `Glance` are in.
    pub fn glanced(&mut self, turn: u64, text: String) -> Vec<Effect> {
        self.glancing = false;
        // A pause or the end has newer words by now.
        let Some(current) = self
            .current
            .as_ref()
            .filter(|c| c.turn == turn && !c.early)
        else {
            return Vec::new();
        };
        let text = if current.woke {
            unphrased(&text)
        } else {
            text
        };
        let shown = self.shown(current.follows, text);
        if plain(&shown).is_empty() {
            return Vec::new();
        }
        self.turns.update_semantic_hint(&shown);
        let mut effects = Vec::with_capacity(2);
        if self.speaking {
            let decision = self
                .barge_in
                .update_partial_transcript_with(&shown, &self.repairer);
            self.maybe_barge_in_quiet(decision, &mut effects);
        }
        effects.push(Effect::Tell(Event::Partial(shown)));
        effects
    }

    /// `text` as it is shown: after the words it finishes, put right.
    fn shown(&self, follows: Option<u64>, text: String) -> String {
        let held = self
            .half
            .as_ref()
            .filter(|h| Some(h.turn) == follows)
            .map(|h| h.text.as_str());
        let text = resolve_repair(self.language, held, &text);
        let text = self.repair_transcript(text);
        correct(&text, &self.corrections)
    }

    fn repair_transcript(&self, text: String) -> String {
        if self.language == Language::En {
            self.repairer.repair(&text).text
        } else {
            text
        }
    }

    /// Whether the recognizer wrote what waking takes.
    fn addressed(&self, text: &str) -> bool {
        if self.alone {
            opens_with_name(text)
        } else {
            named(text)
        }
    }

    fn woke(&mut self, effects: &mut Vec<Effect>) {
        if let Some(current) = &mut self.current {
            current.woke = true;
            current.wanted = true;
            current.only = false;
            effects.push(Effect::Tell(Event::Woke));
        }
    }

    fn end(
        &mut self,
        sound: Vec<f32>,
        now: Instant,
        keyed: bool,
        effects: &mut Vec<Effect>,
    ) -> Result<()> {
        if self.wake.is_some()
            && !self.held
            && self.current.as_ref().is_some_and(|c| !c.woke)
            && self.wake.as_mut().map(Wake::finish).transpose()? == Some(true)
        {
            self.woke(effects);
        }
        let Some(current) = self.current.take() else {
            return Ok(());
        };
        if !current.wanted {
            return Ok(());
        }
        let turn = current.turn;
        if !keyed {
            self.last = Some((turn, now));
        }
        if !current.early {
            self.pending.push(Pending {
                turn,
                ..Pending::default()
            });
            let speech = current.speech;
            effects.push(Effect::Transcribe(Job {
                turn,
                speech,
                sound,
            }));
        }
        if let Some(pending) = self.pending.iter_mut().find(|p| p.turn == turn) {
            pending.ended = true;
            pending.began = Some(current.began);
            pending.woke = current.woke;
            pending.over = current.over;
            pending.direct = current.direct;
            pending.overheard = current.overheard(self.wake.is_some());
            pending.follows = current.follows;
            pending.only = current.only;
            pending.stopped = Some(now);
            pending.keyed = keyed;
        }
        self.settle(turn, now, effects);
        Ok(())
    }

    /// The words of a job are in.
    pub fn transcribed(&mut self, turn: u64, text: String, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        let Some(pending) = self.pending.iter_mut().find(|p| p.turn == turn) else {
            return effects;
        };
        pending.text = Some(text.clone());
        if !pending.ended {
            let (woke, direct, over) = (pending.woke, pending.direct, pending.over);
            let (overheard, follows, only) = (pending.overheard, pending.follows, pending.only);
            let finishes = self
                .half
                .as_ref()
                .is_some_and(|h| Some(h.turn) == follows);
            let overheard =
                !finishes && (overheard || (woke && !direct && !self.addressed(&text)));
            let own = over && self.own(&text);
            // A "stop" does not wait for the end of the turn.
            let stop = if overheard || own {
                stops(self.language, &text)
            } else {
                read(self.language, &text) == Some(Word::Stop)
            };
            if stop {
                self.pending.retain(|p| p.turn != turn);
                if let Some(current) = &mut self.current {
                    current.wanted = false;
                }
                self.stop(&mut effects);
            } else if !text.is_empty() && !overheard && !own && (!only || finishes) {
                let shown = self.shown(follows, text);
                self.turns.update_semantic_hint(&shown);
                if self.speaking {
                    let decision = self
                        .barge_in
                        .update_partial_transcript_with(&shown, &self.repairer);
                    self.maybe_barge_in_quiet(decision, &mut effects);
                }
                effects.push(Effect::Tell(Event::Early(shown)));
            }
            return effects;
        }
        self.settle(turn, now, &mut effects);
        effects
    }

    fn stop(&mut self, effects: &mut Vec<Effect>) {
        self.question = None;
        self.forget();
        effects.push(Effect::Tell(Event::Stop));
        effects.push(Effect::Quiet);
    }

    /// The words of `turn` could not be made.
    pub fn failed(&mut self, turn: u64, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.pending.retain(|p| p.turn != turn);
        self.next(turn, now, &mut effects);
        effects
    }

    /// Acts on a turn that has both ended and been transcribed.
    fn settle(&mut self, turn: u64, now: Instant, effects: &mut Vec<Effect>) {
        let Some(at) = self
            .pending
            .iter()
            .position(|p| p.turn == turn && p.ended && p.text.is_some())
        else {
            return;
        };
        // Words are taken in the order they were said.
        let first = self.pending[at].follows;
        if self.pending.iter().any(|p| Some(p.turn) == first) {
            return;
        }
        let pending = self.pending.remove(at);
        self.conclude(pending, now, effects);
        self.next(turn, now, effects);
    }

    /// Settles what waited for `turn`.
    fn next(&mut self, turn: u64, now: Instant, effects: &mut Vec<Effect>) {
        let after = self.pending.iter().find(|p| p.follows == Some(turn));
        if let Some(after) = after.map(|p| p.turn) {
            self.settle(after, now, effects);
        }
    }

    fn conclude(&mut self, pending: Pending, now: Instant, effects: &mut Vec<Effect>) {
        let finishes = self
            .half
            .as_ref()
            .is_some_and(|h| Some(h.turn) == pending.follows);
        let held = if finishes {
            self.half.take()
        } else {
            None
        };
        if held.is_none() && pending.only {
            // Talk after a finished request. It leads nothing on.
            if self.last.is_some_and(|(turn, _)| turn == pending.turn) {
                self.last = None;
            }
            return;
        }
        let mut text = pending.text.unwrap_or_default();
        // The keyword model also answers to names that only sound alike; the
        // recognizer has to have written ours too.
        let woke =
            pending.woke && (pending.direct || held.is_some() || self.addressed(&text));
        let overheard = held.is_none() && (pending.overheard || (pending.woke && !woke));
        let own = pending.over && self.own(&text);
        if woke {
            text = unphrased(&text);
        }
        if plain(&text).is_empty() {
            if held.is_some() {
                self.half = held;
            } else if woke {
                self.awake = Some(now + AWAKE);
            }
            return;
        }
        let whole = read(self.language, &text);
        // "the page is about, stop": the stop counts, the rest is not a request.
        let stop = whole == Some(Word::Stop) || ((overheard || own) && stops(self.language, &text));
        if stop {
            return self.stop(effects);
        }
        if self.backchannel_aware_barge_in
            && pending.over
            && !self.barge_in_interrupted
            && held.is_none()
            && self.question.is_none()
            && self.barge_in.classify_text_with(&text, &self.repairer)
                == SemanticClass::Backchannel
        {
            return;
        }
        // While a question waits, "no, the other one" is a no, and "yes, and
        // then we left" is neither an answer nor a request.
        let first = self.question.and(leading(self.language, &text));
        let word = match (whole, first) {
            // A yes heard over a reply may be the reply's own.
            (Some(Word::Yes), _) if pending.over => None,
            (Some(word), _) => Some(word),
            (None, Some(Word::No)) => Some(Word::No),
            (None, None) if !overheard && !own => {
                // Pure hesitation ("um", "uh...") never emits on its own; if a
                // partial request was waiting, extend its thinking window.
                if filler_only(&text) {
                    if let Some(mut other) = held {
                        other.turn = pending.turn;
                        other.ended = pending.stopped.unwrap_or(now);
                        other.wait = THINKING_JOIN;
                        self.half = Some(other);
                    } else if let Some(other) = self.half.take() {
                        self.said(other.text, now, effects);
                    } else if woke {
                        self.awake = Some(now + AWAKE);
                    }
                    return;
                }
                let hesitation = !unfinished(self.language, &text)
                    && thinking_pause(self.language, &text);
                let began = held.as_ref().map(|h| h.since);
                let text = resolve_repair(
                    self.language,
                    held.as_ref().map(|h| h.text.as_str()),
                    &text,
                );
                if plain(&text).is_empty() {
                    if let Some(other) = self.half.take() {
                        self.said(other.text, now, effects);
                    } else if woke {
                        self.awake = Some(now + AWAKE);
                    }
                    return;
                }
                // Words that waited for another turn go first.
                if let Some(other) = self.half.take() {
                    self.said(other.text, now, effects);
                }
                let hold = !pending.keyed && (unfinished(self.language, &text) || hesitation);
                if hold {
                    let ended = pending.stopped.unwrap_or(now);
                    self.half = Some(Half {
                        turn: pending.turn,
                        text,
                        ended,
                        since: began.unwrap_or(ended),
                        wait: if hesitation { THINKING_JOIN } else { JOIN },
                    });
                    return;
                }
                return self.said(text, now, effects);
            }
            _ => None,
        };
        // Neither a request nor the end of one: what waits, waits on.
        if held.is_some() {
            self.half = held;
        }
        // A yes or no is an answer or nothing, never a request.
        let began = pending.began.unwrap_or(now);
        if let Some(a) = word.and_then(|word| answer(&mut self.question, word, began)) {
            effects.push(Effect::Tell(Event::Answer(a)));
        }
    }

    /// Tells the request.
    fn said(&mut self, text: String, now: Instant, effects: &mut Vec<Effect>) {
        // The next one may follow without the phrase.
        if self.wake.is_some() {
            self.awake = (!self.stay.is_zero()).then(|| now + self.stay);
        }
        let text = self.repair_transcript(text);
        let text = correct(&text, &self.corrections);
        effects.push(Effect::Tell(Event::Said(text)));
    }
}
