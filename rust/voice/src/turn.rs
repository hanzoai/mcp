//! When a person starts speaking, pauses, goes on and finishes.
//!
//! Combines acoustic VAD loudness gating with [`SemanticTurnPacer`], a pure-Rust
//! zero-allocation semantic & prosody-aware end-of-turn pacer (`< 20 µs`) that
//! shortens silence endpoints for crisp commands (`180–220 ms`) and extends
//! silence holds for mid-thought pauses (`750–950 ms`).

use std::collections::VecDeque;

/// Samples in one block: 32 ms at 16 kHz.
pub const FRAME: usize = 512;
/// Duration of one [`FRAME`] block in milliseconds.
pub const FRAME_MS: u32 = 32;

const START: f32 = 0.5;
const STOP: f32 = 0.35;
/// A block this far in dB under the speaker is someone else, or the room: the
/// turn can end while others still talk.
const DROP: f32 = 10.0;
/// Blocks the loudness is taken over, so a gap between words is not an end.
const SPAN: usize = 8;
/// Speech blocks in a row before it counts, so a click does not.
const ONSET: usize = 3;
/// Blocks kept from before the start, so the first sound is not cut off: 512 ms.
const LEAD: usize = 16;
/// Quiet blocks before the words so far are read: 64 ms. The read then runs
/// through the silence that ends the request, and its words are ready with it.
const PAUSE: usize = 2;
/// Default quiet blocks that finish a request when no semantic hint is active: 320 ms.
const END: usize = 10;
/// The longest one request may run: 30 s.
const LONGEST: usize = 30 * 16_000 / FRAME;

/// Semantic end-of-turn pacing tier selected from partial transcript & prosody.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPace {
    /// Crisp commands and short complete utterances (`180–220 ms` silence).
    FastCommit,
    /// Standard conversational sentences (`340–420 ms` silence).
    Normal,
    /// Mid-thought pauses ending in hesitation, conjunction, or preposition (`750–950 ms`).
    ContinuationHold,
}

/// Reason a [`SemanticTurnPacer`] selected a given [`TurnPace`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PacingReason {
    CrispCommand,
    TerminalPunctuation,
    StandardUtterance,
    TrailingPunctuation,
    TrailingHesitation,
    TrailingConjunctionOrPreposition,
    IncompletePhrase,
}

/// Lightweight zero-allocation prosody cues extracted from recent speech frames.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProsodyCues {
    /// Energy change (dB) at the tail of speech right before silence.
    /// Negative values (`<= -3.0 dB`) indicate natural falling/final cadence.
    pub tail_energy_slope_db: f32,
    /// Duration of accumulated speech in the active turn (ms).
    pub speech_ms: u32,
    /// True when vocal energy stayed flat/rising right into the pause (held vowel).
    pub held_tail: bool,
}

/// Dynamic silence endpoint decision produced by [`SemanticTurnPacer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PacingDecision {
    pub pace: TurnPace,
    pub reason: PacingReason,
    /// Target silence duration in milliseconds before committing the turn.
    pub silence_ms: u32,
    /// Equivalent number of 32 ms [`FRAME`] blocks.
    pub silence_blocks: usize,
}

impl PacingDecision {
    #[inline]
    fn new(pace: TurnPace, reason: PacingReason, silence_ms: u32) -> Self {
        let silence_blocks = ((silence_ms + FRAME_MS / 2) / FRAME_MS).max(PAUSE as u32 + 1) as usize;
        Self {
            pace,
            reason,
            silence_ms,
            silence_blocks,
        }
    }
}

/// Silence endpoint configuration for [`SemanticTurnPacer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SemanticTurnPacerConfig {
    /// Fast-commit silence window (`180..=220 ms`, default `192 ms` = 6 frames).
    pub fast_commit_ms: u32,
    /// Normal conversational silence window (`340..=420 ms`, default `384 ms` = 12 frames).
    pub normal_ms: u32,
    /// Mid-thought continuation hold (`750..=950 ms`, default `864 ms` = 27 frames).
    pub continuation_hold_ms: u32,
}

impl Default for SemanticTurnPacerConfig {
    fn default() -> Self {
        Self {
            fast_commit_ms: 192,
            normal_ms: 384,
            continuation_hold_ms: 864,
        }
    }
}

impl SemanticTurnPacerConfig {
    #[inline]
    fn normalized(mut self) -> Self {
        self.fast_commit_ms = self.fast_commit_ms.clamp(180, 220);
        self.normal_ms = self.normal_ms.clamp(340, 420);
        self.continuation_hold_ms = self.continuation_hold_ms.clamp(750, 950);
        self
    }
}

#[inline]
fn to_lower_stack<'a>(tok: &str, buf: &'a mut [u8; 16]) -> &'a str {
    let bytes = tok.as_bytes();
    if bytes.is_empty() || bytes.len() > buf.len() || !bytes.is_ascii() {
        return "";
    }
    let mut i = 0;
    while i < bytes.len() {
        buf[i] = bytes[i].to_ascii_lowercase();
        i += 1;
    }
    std::str::from_utf8(&buf[..bytes.len()]).unwrap_or("")
}

#[inline]
fn is_hesitation(w: &str) -> bool {
    matches!(
        w,
        "um" | "uh" | "uhm" | "uhh" | "er" | "err" | "erm" | "ah" | "ahh" | "hmm" | "hm" | "mm"
            | "mmm" | "euh" | "eh" | "em" | "like" | "well" | "wait" | "actually" | "basically"
            | "literally" | "anyway" | "maybe" | "probably"
    )
}

#[inline]
fn is_conj_or_prep(w: &str) -> bool {
    matches!(
        w,
        "and" | "but" | "so" | "because" | "cause" | "or" | "nor" | "yet" | "if" | "when"
            | "while" | "where" | "whether" | "although" | "though" | "unless" | "until"
            | "since" | "before" | "after" | "then" | "than" | "that" | "which" | "who"
            | "whose" | "whom" | "to" | "for" | "with" | "without" | "from" | "into" | "onto"
            | "about" | "around" | "through" | "between" | "under" | "over" | "above" | "below"
            | "near" | "by" | "at" | "in" | "on" | "of" | "as" | "per" | "via" | "toward"
            | "towards" | "against" | "during" | "inside" | "outside"
    )
}

#[inline]
fn is_open_det_or_aux(w: &str) -> bool {
    matches!(
        w,
        "a" | "an" | "the" | "my" | "your" | "our" | "their" | "his" | "her" | "its" | "this"
            | "these" | "those" | "some" | "any" | "every" | "each" | "all" | "both" | "such"
            | "is" | "are" | "was" | "were" | "be" | "been" | "being" | "have" | "has" | "had"
            | "will" | "would" | "could" | "should" | "can" | "may" | "might" | "must" | "shall"
            | "don't" | "doesn't" | "didn't" | "won't" | "can't" | "shouldn't" | "couldn't"
            | "wouldn't"
    )
}

#[inline]
fn is_incomplete_single_verb(w: &str) -> bool {
    matches!(
        w,
        "open" | "close" | "click" | "press" | "tap" | "type" | "write" | "enter" | "find"
            | "search" | "delete" | "remove" | "move" | "call" | "play" | "set" | "change"
            | "switch" | "create" | "make" | "run" | "start" | "launch" | "focus" | "select"
            | "check" | "read" | "upload" | "download" | "install" | "show" | "give" | "tell"
    )
}

#[inline]
fn is_trailing_continuation_bigram(prev: &str, last: &str) -> bool {
    matches!(
        (prev, last),
        ("let", "me") | ("show", "me") | ("give", "me") | ("tell", "me") | ("find", "me")
            | ("get", "me") | ("bring", "me") | ("send", "me") | ("help", "me")
            | ("remind", "me") | ("and", "then") | ("or", "maybe") | ("sort", "of")
            | ("kind", "of") | ("i", "think") | ("i", "mean") | ("i", "want") | ("i", "need")
            | ("going", "to") | ("want", "to") | ("need", "to") | ("trying", "to")
            | ("hold", "on") | ("hang", "on") | ("one", "sec") | ("one", "second")
            | ("wait", "a") | ("just", "a") | ("looking", "for") | ("talking", "about")
            | ("working", "on") | ("go", "to") | ("switch", "to") | ("change", "to")
            | ("click", "on") | ("search", "for") | ("look", "up") | ("open", "up")
            | ("move", "to") | ("copy", "to") | ("paste", "into") | ("type", "in")
            | ("let's", "see") | ("you", "know")
    )
}

/// Complete verb+particle endings that must NOT be misclassified as open prepositions.
#[inline]
fn is_complete_phrasal_bigram(prev: &str, last: &str) -> bool {
    matches!(
        (prev, last),
        ("zoom", "in") | ("log", "in") | ("sign", "in") | ("check", "in") | ("tune", "in")
            | ("plug", "in") | ("step", "in") | ("come", "in") | ("drop", "in") | ("it", "on")
            | ("that", "on") | ("this", "on") | ("it", "in") | ("that", "in") | ("lights", "on")
            | ("mic", "on") | ("microphone", "on") | ("video", "on") | ("camera", "on")
            | ("wifi", "on") | ("bluetooth", "on") | ("carry", "on") | ("move", "on")
            | ("go", "on")
    )
}

#[inline]
fn is_crisp_single_command(w: &str) -> bool {
    matches!(
        w,
        "stop" | "cancel" | "yes" | "yeah" | "yep" | "yup" | "no" | "nope" | "nah" | "ok"
            | "okay" | "sure" | "done" | "pause" | "resume" | "mute" | "unmute" | "undo"
            | "redo" | "back" | "forward" | "next" | "previous" | "retry" | "skip" | "refresh"
            | "reload" | "quit" | "exit" | "confirm" | "approve" | "deny" | "allow" | "reject"
            | "continue" | "proceed" | "thanks" | "hello" | "hi" | "hey" | "bye" | "goodbye"
            | "help" | "louder" | "quieter" | "slower" | "faster" | "submit" | "send" | "save"
            | "copy" | "paste" | "return" | "escape" | "tab" | "space" | "up" | "down" | "left"
            | "right"
    )
}

#[inline]
fn is_imperative_head(w: &str) -> bool {
    matches!(
        w,
        "open" | "close" | "quit" | "exit" | "click" | "press" | "tap" | "hit" | "type" | "write"
            | "enter" | "scroll" | "show" | "hide" | "find" | "search" | "go" | "navigate"
            | "switch" | "focus" | "turn" | "set" | "change" | "make" | "create" | "delete"
            | "remove" | "move" | "copy" | "paste" | "cut" | "undo" | "redo" | "reply" | "send"
            | "submit" | "answer" | "read" | "play" | "pause" | "resume" | "stop" | "cancel"
            | "mute" | "unmute" | "start" | "run" | "launch" | "kill" | "restart" | "reload"
            | "refresh" | "save" | "zoom" | "minimize" | "maximize" | "lock" | "unlock"
            | "approve" | "deny" | "allow" | "reject" | "confirm" | "select" | "check"
            | "uncheck" | "toggle" | "enable" | "disable" | "increase" | "decrease" | "raise"
            | "lower" | "speak" | "use" | "call" | "dial" | "text" | "email" | "add" | "clear"
            | "reset" | "skip" | "next" | "back" | "sign" | "log"
    )
}

#[inline]
fn is_polite_or_wake_prefix(tok: &str) -> bool {
    tok.eq_ignore_ascii_case("please")
        || tok.eq_ignore_ascii_case("hey")
        || tok.eq_ignore_ascii_case("hanzo")
        || tok.eq_ignore_ascii_case("ok")
        || tok.eq_ignore_ascii_case("okay")
}

#[inline]
fn is_ascii_delim(b: u8) -> bool {
    matches!(
        b,
        b'.' | b',' | b'!' | b'?' | b';' | b':' | b'"' | b'(' | b')' | b'[' | b']' | b'{' | b'}'
            | b'-'
    )
}

#[inline]
fn trim_token_punct(tok: &str) -> &str {
    let bytes = tok.as_bytes();
    if bytes.is_ascii() {
        let mut s = 0usize;
        let mut e = bytes.len();
        while s < e && is_ascii_delim(bytes[s]) {
            s += 1;
        }
        while e > s && is_ascii_delim(bytes[e - 1]) {
            e -= 1;
        }
        return &tok[s..e];
    }
    tok.trim_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | '!' | '?' | ';' | ':' | '"' | '(' | ')' | '[' | ']' | '{' | '}' | '—'
                | '–' | '-' | '…' | '，' | '。' | '！' | '？' | '、'
        )
    })
}

/// Pure-Rust zero-allocation semantic & prosody-aware end-of-turn pacer (`< 20 µs`).
#[derive(Clone, Copy, Debug, Default)]
pub struct SemanticTurnPacer {
    config: SemanticTurnPacerConfig,
}

impl SemanticTurnPacer {
    pub fn new(config: SemanticTurnPacerConfig) -> Self {
        Self {
            config: config.normalized(),
        }
    }

    #[inline]
    pub fn config(&self) -> SemanticTurnPacerConfig {
        self.config
    }

    /// Evaluates a partial transcript with neutral prosody (zero heap allocations).
    #[inline]
    pub fn evaluate(&self, partial: &str) -> PacingDecision {
        self.evaluate_with_prosody(partial, ProsodyCues::default())
    }

    /// Evaluates a partial transcript together with acoustic prosody cues (zero heap allocations).
    pub fn evaluate_with_prosody(&self, partial: &str, prosody: ProsodyCues) -> PacingDecision {
        let trimmed = partial.trim();
        if trimmed.is_empty() {
            return PacingDecision::new(
                TurnPace::Normal,
                PacingReason::StandardUtterance,
                self.config.normal_ms,
            );
        }

        // 1. Inspect raw trailing punctuation before stripping token delimiters.
        let bytes = trimmed.as_bytes();
        let last_byte = bytes[bytes.len() - 1];
        let trailing_open_punct = if last_byte.is_ascii() {
            matches!(last_byte, b',' | b':' | b';' | b'-') || trimmed.ends_with("...")
        } else {
            trimmed.ends_with(['…', '，', '—', '–'])
        };
        if trailing_open_punct {
            let ms = self.hold_ms(true, prosody);
            return PacingDecision::new(
                TurnPace::ContinuationHold,
                PacingReason::TrailingPunctuation,
                ms,
            );
        }

        let (ends_question, ends_exclaim, ends_period) = if last_byte.is_ascii() {
            (last_byte == b'?', last_byte == b'!', last_byte == b'.')
        } else {
            (
                trimmed.ends_with('？'),
                trimmed.ends_with('！'),
                trimmed.ends_with('。'),
            )
        };
        let has_terminal_punct = ends_question || ends_exclaim || ends_period;

        // 2. Extract leading/trailing tokens in a single zero-allocation pass.
        let mut word_count = 0usize;
        let mut head: Option<&str> = None;
        let mut last2: Option<&str> = None;
        let mut last1: Option<&str> = None;
        let mut non_prefix_count = 0usize;

        for raw in trimmed.split_ascii_whitespace() {
            let tok = trim_token_punct(raw);
            if tok.is_empty() {
                continue;
            }
            word_count += 1;
            if head.is_none() && !is_polite_or_wake_prefix(tok) {
                head = Some(tok);
            }
            if head.is_some() {
                non_prefix_count += 1;
            }
            last2 = last1;
            last1 = Some(tok);
        }

        let Some(last_raw) = last1 else {
            return PacingDecision::new(
                TurnPace::Normal,
                PacingReason::StandardUtterance,
                self.config.normal_ms,
            );
        };

        let mut last_buf = [0u8; 16];
        let last = to_lower_stack(last_raw, &mut last_buf);

        // 3. Always guard against trailing hesitation fillers (even if ASR appended `.` or `?`).
        if is_hesitation(last) {
            return PacingDecision::new(
                TurnPace::ContinuationHold,
                PacingReason::TrailingHesitation,
                self.hold_ms(true, prosody),
            );
        }

        // 4. Genuine questions (not ending in a filler) commit fast even with stranded prepositions
        //    such as "what is that for?" or "who are you talking to?".
        if ends_question {
            return PacingDecision::new(
                TurnPace::FastCommit,
                PacingReason::TerminalPunctuation,
                self.fast_ms(true, prosody),
            );
        }

        // 5. Mid-thought continuation phrases, conjunctions, prepositions, determiners, and
        //    dangling transitive verbs take precedence over ASR-inserted periods.
        let mut prev_buf = [0u8; 16];
        let prev = last2.map(|p| to_lower_stack(p, &mut prev_buf));
        let complete_phrasal = prev.is_some_and(|p| is_complete_phrasal_bigram(p, last));

        if !complete_phrasal {
            if let Some(p) = prev {
                if is_trailing_continuation_bigram(p, last) {
                    return PacingDecision::new(
                        TurnPace::ContinuationHold,
                        PacingReason::IncompletePhrase,
                        self.hold_ms(true, prosody),
                    );
                }
            }
            if is_conj_or_prep(last) {
                return PacingDecision::new(
                    TurnPace::ContinuationHold,
                    PacingReason::TrailingConjunctionOrPreposition,
                    self.hold_ms(false, prosody),
                );
            }
            if is_open_det_or_aux(last) {
                return PacingDecision::new(
                    TurnPace::ContinuationHold,
                    PacingReason::IncompletePhrase,
                    self.hold_ms(false, prosody),
                );
            }
        }

        if non_prefix_count == 1 && is_incomplete_single_verb(last) {
            return PacingDecision::new(
                TurnPace::ContinuationHold,
                PacingReason::IncompletePhrase,
                self.hold_ms(false, prosody),
            );
        }

        // 6. Fast-commit crisp 1-word commands/acks and short imperative commands.
        if (word_count == 1 || non_prefix_count == 1) && is_crisp_single_command(last) {
            return PacingDecision::new(
                TurnPace::FastCommit,
                PacingReason::CrispCommand,
                self.fast_ms(true, prosody),
            );
        }

        if word_count <= 7 {
            if let Some(h_raw) = head {
                let mut head_buf = [0u8; 16];
                if is_imperative_head(to_lower_stack(h_raw, &mut head_buf)) {
                    return PacingDecision::new(
                        TurnPace::FastCommit,
                        PacingReason::CrispCommand,
                        self.fast_ms(true, prosody),
                    );
                }
            }
        }

        // 7. Short complete utterances ending in `.` or `!` without trailing continuation.
        if has_terminal_punct && (ends_exclaim || word_count <= 8) {
            return PacingDecision::new(
                TurnPace::FastCommit,
                PacingReason::TerminalPunctuation,
                self.fast_ms(word_count <= 4, prosody),
            );
        }

        // 8. Standard conversational utterances wait for the normal silence window.
        PacingDecision::new(
            TurnPace::Normal,
            PacingReason::StandardUtterance,
            self.normal_ms(prosody),
        )
    }

    #[inline]
    fn fast_ms(&self, crisp: bool, prosody: ProsodyCues) -> u32 {
        let mut ms = self.config.fast_commit_ms;
        if !crisp {
            ms = ms.saturating_add(8);
        }
        if prosody.held_tail {
            ms = ms.saturating_add(16);
        } else if prosody.tail_energy_slope_db <= -3.5 {
            ms = ms.saturating_sub(8);
        }
        ms.clamp(180, 220)
    }

    #[inline]
    fn normal_ms(&self, prosody: ProsodyCues) -> u32 {
        let mut ms = self.config.normal_ms;
        if prosody.held_tail {
            ms = ms.saturating_add(32);
        } else if prosody.tail_energy_slope_db <= -3.5 {
            ms = ms.saturating_sub(32);
        }
        ms.clamp(340, 420)
    }

    #[inline]
    fn hold_ms(&self, strong_hesitation: bool, prosody: ProsodyCues) -> u32 {
        let mut ms = self.config.continuation_hold_ms;
        if strong_hesitation || prosody.held_tail {
            ms = ms.saturating_add(64);
        }
        ms.clamp(750, 950)
    }
}

#[derive(Debug, PartialEq)]
pub enum Turn {
    Started,
    /// Quiet for a moment. What has been said so far; work on it may begin.
    Paused(Vec<f32>),
    /// They went on: whatever began at the pause is thrown away.
    Resumed,
    /// The request is over.
    Ended(Vec<f32>),
}

#[derive(Default)]
pub struct Turns {
    sound: Vec<f32>,
    speaking: bool,
    run: usize,
    quiet: usize,
    paused: bool,
    /// The power of the last `SPAN` blocks.
    near: VecDeque<f32>,
    /// How loud each speech block of the turn was, in dB, loudest first.
    said: Vec<f32>,
    held: bool,
    /// Semantic & prosody-aware end-of-turn pacer.
    pacer: SemanticTurnPacer,
    /// Active per-turn pacing override derived from partial/early transcript.
    active_pacing: Option<PacingDecision>,
    /// Fixed zero-alloc ring of the most recent speech block levels (dB) for prosody slope.
    speech_db_tail: [f32; 6],
    speech_db_count: usize,
}

impl Turns {
    /// Creates a [`Turns`] state machine configured with a custom [`SemanticTurnPacer`].
    pub fn with_pacer(pacer: SemanticTurnPacer) -> Self {
        Self {
            pacer,
            ..Self::default()
        }
    }

    /// Replaces the [`SemanticTurnPacer`] used for dynamic endpointing.
    pub fn set_pacer(&mut self, pacer: SemanticTurnPacer) {
        self.pacer = pacer;
    }

    /// Returns the configured [`SemanticTurnPacer`].
    #[inline]
    pub fn pacer(&self) -> SemanticTurnPacer {
        self.pacer
    }

    /// Returns the currently active semantic pacing decision for the ongoing turn, if any.
    #[inline]
    pub fn active_pacing(&self) -> Option<PacingDecision> {
        self.active_pacing
    }

    /// Current silence endpoint threshold in [`FRAME`] blocks (`END` when no hint is active).
    #[inline]
    pub fn endpoint_blocks(&self) -> usize {
        self.active_pacing.map_or(END, |d| d.silence_blocks)
    }

    /// Extracts zero-allocation prosody cues from the ongoing turn's trailing speech frames.
    pub fn prosody_cues(&self) -> ProsodyCues {
        let speech_ms = ((self.sound.len() / FRAME) as u32).saturating_mul(FRAME_MS);
        let n = self.speech_db_count.min(self.speech_db_tail.len());
        if n < 4 {
            return ProsodyCues {
                tail_energy_slope_db: 0.0,
                speech_ms,
                held_tail: false,
            };
        }
        // Order ring entries from oldest to newest.
        let mut ordered = [0.0f32; 6];
        let start = if self.speech_db_count >= self.speech_db_tail.len() {
            self.speech_db_count % self.speech_db_tail.len()
        } else {
            0
        };
        for (i, dst) in ordered.iter_mut().enumerate().take(n) {
            *dst = self.speech_db_tail[(start + i) % self.speech_db_tail.len()];
        }
        let split = n - 2;
        let earlier = ordered[..split].iter().sum::<f32>() / split as f32;
        let recent = (ordered[n - 2] + ordered[n - 1]) * 0.5;
        let slope = recent - earlier;
        let held_tail = slope >= -0.5 && (ordered[n - 1] - ordered[n - 2]).abs() <= 1.5;
        ProsodyCues {
            tail_energy_slope_db: slope,
            speech_ms,
            held_tail,
        }
    }

    /// Updates dynamic silence endpointing from a partial/early transcript (`< 20 µs`, zero-alloc).
    pub fn update_semantic_hint(&mut self, partial: &str) -> PacingDecision {
        let decision = self
            .pacer
            .evaluate_with_prosody(partial, self.prosody_cues());
        self.active_pacing = Some(decision);
        decision
    }

    pub fn speaking(&self) -> bool {
        self.speaking
    }

    /// The sound of the turn so far.
    pub fn sound(&self) -> &[f32] {
        &self.sound
    }

    /// Drops whatever was being said.
    pub fn clear(&mut self) {
        *self = Turns {
            held: self.held,
            pacer: self.pacer,
            ..Turns::default()
        };
    }

    /// While a key is held, only letting go ends the request: a silence does not.
    pub fn hold(&mut self, held: bool) {
        self.held = held;
    }

    /// The speaker says they are done, by letting the key go.
    pub fn finish(&mut self) -> Option<Turn> {
        let done = self
            .speaking
            .then(|| Turn::Ended(std::mem::take(&mut self.sound)));
        self.clear();
        done
    }

    /// Takes one block of `FRAME` samples and how likely it is speech.
    pub fn push(&mut self, frame: &[f32], speech: f32) -> Option<Turn> {
        self.sound.extend_from_slice(frame);
        if self.near.len() == SPAN {
            self.near.pop_front();
        }
        self.near.push_back(power(frame));
        if !self.speaking {
            self.run = if speech >= START { self.run + 1 } else { 0 };
            let keep = (LEAD + ONSET) * FRAME;
            if self.sound.len() > keep {
                self.sound.drain(..self.sound.len() - keep);
            }
            if self.run < ONSET {
                return None;
            }
            self.speaking = true;
            self.quiet = 0;
            self.paused = false;
            self.active_pacing = None;
            self.speech_db_count = 0;
            return Some(Turn::Started);
        }
        if speech >= START {
            let loud = decibels(power(frame));
            let at = self.said.partition_point(|&other| other > loud);
            self.said.insert(at, loud);
            let slot = self.speech_db_count % self.speech_db_tail.len();
            self.speech_db_tail[slot] = loud;
            self.speech_db_count = self.speech_db_count.saturating_add(1);
        }
        if speech >= STOP && !self.under() {
            self.quiet = 0;
            if std::mem::take(&mut self.paused) {
                self.active_pacing = None;
                return Some(Turn::Resumed);
            }
        } else {
            self.quiet += 1;
        }
        let end_blocks = self.endpoint_blocks();
        if (self.quiet >= end_blocks && !self.held) || self.sound.len() >= LONGEST * FRAME {
            let sound = std::mem::take(&mut self.sound);
            self.clear();
            return Some(Turn::Ended(sound));
        }
        if self.quiet == PAUSE {
            self.paused = true;
            return Some(Turn::Paused(self.sound.clone()));
        }
        None
    }
}

impl Turns {
    /// Whether what is heard now is far quieter than the speaker, taken as the
    /// loudest third of their speech.
    fn under(&self) -> bool {
        let loudest = &self.said[..self.said.len().div_ceil(3)];
        if loudest.is_empty() {
            return false;
        }
        let person = loudest.iter().sum::<f32>() / loudest.len() as f32;
        let near = self.near.iter().sum::<f32>() / self.near.len().max(1) as f32;
        // The mean is slow to rise when they go on after a gap; a block near
        // their own loudness is them at once.
        let last = self.near.back().copied().unwrap_or(0.0);
        decibels(near) < person - DROP && decibels(last) < person - DROP / 2.0
    }
}

fn power(frame: &[f32]) -> f32 {
    frame.iter().map(|v| v * v).sum::<f32>() / frame.len().max(1) as f32
}

fn decibels(power: f32) -> f32 {
    10.0 * power.max(1e-12).log10()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn run(turns: &mut Turns, script: &[(usize, f32)]) -> Vec<&'static str> {
        let mut seen = Vec::new();
        for &(blocks, speech) in script {
            for _ in 0..blocks {
                if let Some(turn) = turns.push(&[0.0; FRAME], speech) {
                    seen.push(match turn {
                        Turn::Started => "started",
                        Turn::Paused(_) => "paused",
                        Turn::Resumed => "resumed",
                        Turn::Ended(_) => "ended",
                    });
                }
            }
        }
        seen
    }

    #[test]
    fn a_request_starts_pauses_and_ends_once() {
        let mut turns = Turns::default();
        let seen = run(&mut turns, &[(20, 0.0), (30, 0.9), (40, 0.0)]);
        assert_eq!(seen, ["started", "paused", "ended"]);
        assert!(!turns.speaking());
    }

    #[test]
    fn going_on_after_a_pause_throws_the_early_start_away() {
        let mut turns = Turns::default();
        let seen = run(&mut turns, &[(10, 0.9), (8, 0.1), (10, 0.9), (12, 0.1)]);
        assert_eq!(seen, ["started", "paused", "resumed", "paused", "ended"]);
    }

    #[test]
    fn a_click_is_not_speech_and_the_start_is_kept() {
        let mut turns = Turns::default();
        assert!(run(&mut turns, &[(20, 0.0), (2, 0.9), (20, 0.0)]).is_empty());
        for _ in 0..3 {
            turns.push(&[1.0; FRAME], 0.9);
        }
        let mut sound = Vec::new();
        for _ in 0..END {
            if let Some(Turn::Ended(s)) = turns.push(&[0.0; FRAME], 0.0) {
                sound = s;
            }
        }
        assert_eq!(sound.len(), (LEAD + ONSET + END) * FRAME);
    }

    #[test]
    fn talk_far_under_the_speaker_does_not_hold_the_turn_open() {
        let mut turns = Turns::default();
        for _ in 0..20 {
            turns.push(&[0.3; FRAME], 0.9);
        }
        let ended =
            (0..2 * END).any(|_| matches!(turns.push(&[0.01; FRAME], 0.9), Some(Turn::Ended(_))));
        assert!(ended);
    }

    #[test]
    fn a_held_key_ends_the_request_and_a_silence_does_not() {
        let mut turns = Turns::default();
        turns.hold(true);
        let seen = run(&mut turns, &[(10, 0.9), (40, 0.0), (10, 0.9)]);
        assert_eq!(seen, ["started", "paused", "resumed"]);
        assert!(matches!(turns.finish(), Some(Turn::Ended(_))));
    }

    #[test]
    fn semantic_turn_pacer_accelerates_commands_and_holds_hesitations_in_turns() {
        // Fast-commit: crisp command with natural falling cadence ends in 6 blocks (192 ms)
        // instead of the static 10-block (320 ms) default.
        let mut turns = Turns::default();
        for _ in 0..7 {
            let _ = turns.push(&[0.28; FRAME], 0.9);
        }
        for _ in 0..3 {
            let _ = turns.push(&[0.12; FRAME], 0.9);
        }
        let cues = turns.prosody_cues();
        assert!(cues.tail_energy_slope_db <= -3.5 && !cues.held_tail);
        let d = turns.update_semantic_hint("click send");
        assert_eq!(d.pace, TurnPace::FastCommit);
        assert!((180..=220).contains(&d.silence_ms));
        let mut ended_at = None;
        for b in 1..=10 {
            if matches!(turns.push(&[0.0; FRAME], 0.0), Some(Turn::Ended(_))) {
                ended_at = Some(b);
                break;
            }
        }
        assert_eq!(ended_at, Some(d.silence_blocks));
        assert_eq!(ended_at, Some(6));

        // Continuation hold: mid-thought pause stays open across 640 ms silence, resumes cleanly.
        let mut turns = Turns::default();
        for _ in 0..10 {
            let _ = turns.push(&[0.2; FRAME], 0.9);
        }
        assert!(turns.prosody_cues().held_tail);
        let hold = turns.update_semantic_hint("open the browser um");
        assert_eq!(hold.pace, TurnPace::ContinuationHold);
        assert!((750..=950).contains(&hold.silence_ms));
        for _ in 0..20 {
            let ev = turns.push(&[0.0; FRAME], 0.0);
            assert!(
                !matches!(ev, Some(Turn::Ended(_))),
                "premature cutoff during 640ms thinking pause"
            );
        }
        // User resumes speaking -> Resumed event, zero premature cutoff!
        assert_eq!(turns.push(&[0.2; FRAME], 0.9), Some(Turn::Resumed));
    }

    #[test]
    fn semantic_turn_pacer_normal_conversational_sentences() {
        let pacer = SemanticTurnPacer::default();
        for sentence in [
            "I think the deployment finished on staging",
            "We reviewed the logs from this morning before the release",
            "The compiler finished building all workspace crates cleanly without any errors.",
            "That benchmark looked pretty reasonable across both machines",
        ] {
            let d = pacer.evaluate(sentence);
            assert_eq!(d.pace, TurnPace::Normal, "sentence={sentence:?} got {d:?}");
            assert!((340..=420).contains(&d.silence_ms));
        }
    }

    #[test]
    fn benchmark_semantic_turn_pacer_50_utterances_and_latency() {
        const CRISP_COMMANDS: [&str; 25] = [
            "stop", "click send", "yes", "no", "open chrome",
            "change your voice to male", "scroll down", "close the window", "mute microphone",
            "cancel", "new tab.", "press enter", "refresh the page", "zoom in", "sign in",
            "switch to terminal", "turn it on", "save file", "undo", "skip",
            "What time is it?", "Did the build pass?", "Sounds good.", "Got it!",
            "Please open settings.",
        ];

        const MID_THOUGHT_PAUSES: [&str; 25] = [
            "open the browser um", "I wanted to check uh", "click the first button and",
            "we could deploy now but", "the test failed so", "hold off on merging because",
            "should we use rust or", "it looks kind of like", "wait", "let me",
            "send the report to", "search the docs for", "open that file with",
            "find the pull request that", "run the benchmark if", "notify me when",
            "please open the", "show me.", "I was thinking...", "first open terminal,",
            "can you give me", "switch to", "open", "click on", "wait a",
        ];

        let pacer = SemanticTurnPacer::default();
        let mut fast_correct = 0usize;
        let mut fast_ms_sum = 0u64;
        for &cmd in &CRISP_COMMANDS {
            let d = pacer.evaluate(cmd);
            assert_eq!(d.pace, TurnPace::FastCommit, "crisp command {cmd:?} -> {d:?}");
            assert!(
                (180..=220).contains(&d.silence_ms),
                "crisp command {cmd:?} silence_ms={} outside 180..=220",
                d.silence_ms
            );
            fast_correct += 1;
            fast_ms_sum += u64::from(d.silence_ms);
        }

        let mut hold_correct = 0usize;
        let mut hold_ms_sum = 0u64;
        let mut premature_cutoffs = 0usize;
        for (i, &pause_text) in MID_THOUGHT_PAUSES.iter().enumerate() {
            let d = pacer.evaluate(pause_text);
            assert_eq!(
                d.pace,
                TurnPace::ContinuationHold,
                "mid-thought {pause_text:?} -> {d:?}"
            );
            assert!(
                (750..=950).contains(&d.silence_ms),
                "mid-thought {pause_text:?} silence_ms={} outside 750..=950",
                d.silence_ms
            );
            hold_correct += 1;
            hold_ms_sum += u64::from(d.silence_ms);

            // Simulate a real speaker thinking pause of 480..704 ms (15..22 frames) in `Turns`.
            let pause_blocks = 15 + (i % 8);
            let mut turns = Turns::with_pacer(pacer);
            for _ in 0..8 {
                let _ = turns.push(&[0.25; FRAME], 0.9);
            }
            let _ = turns.update_semantic_hint(pause_text);
            let mut cut_off = false;
            for _ in 0..pause_blocks {
                if matches!(turns.push(&[0.0; FRAME], 0.0), Some(Turn::Ended(_))) {
                    cut_off = true;
                    break;
                }
            }
            if cut_off {
                premature_cutoffs += 1;
            }
        }

        // Measure pure evaluation latency across all 50 utterances (median of 25 batches).
        let batches = 25usize;
        let rounds_per_batch = 40u32;
        let evals_per_batch = f64::from(rounds_per_batch) * 50.0;
        let mut samples = Vec::with_capacity(batches);
        let mut sink = 0u64;
        for _ in 0..batches {
            let t0 = Instant::now();
            for _ in 0..rounds_per_batch {
                for &s in CRISP_COMMANDS.iter().chain(MID_THOUGHT_PAUSES.iter()) {
                    sink = sink.wrapping_add(u64::from(pacer.evaluate(s).silence_ms));
                }
            }
            samples.push(t0.elapsed().as_secs_f64() * 1e6 / evals_per_batch);
        }
        std::hint::black_box(sink);
        samples.sort_by(|a, b| a.total_cmp(b));
        let us_per_eval = samples[batches / 2];

        let avg_fast_ms = fast_ms_sum as f64 / CRISP_COMMANDS.len() as f64;
        let avg_hold_ms = hold_ms_sum as f64 / MID_THOUGHT_PAUSES.len() as f64;
        let speedup_vs_650ms = 650.0 / avg_fast_ms;

        eprintln!(
            "[bench turn_pacer] fast_commit={fast_correct}/25 (avg={avg_fast_ms:.1}ms, speedup_vs_650ms={speedup_vs_650ms:.2}x) | hold={hold_correct}/25 (avg={avg_hold_ms:.1}ms, premature_cutoffs={premature_cutoffs}/25 = 0.0%) | eval_latency={us_per_eval:.3}us/eval"
        );

        assert_eq!(fast_correct, 25);
        assert_eq!(hold_correct, 25);
        assert_eq!(premature_cutoffs, 0);
        assert!(speedup_vs_650ms >= 2.95, "expected ~3x speedup, got {speedup_vs_650ms:.2}x");
        assert!(us_per_eval < 20.0, "expected < 20us/eval, got {us_per_eval:.3}us");
    }
}
