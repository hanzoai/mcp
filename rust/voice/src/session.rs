//! Voice as a whole. `Core` decides what each block of sound, each key press
//! and each transcript mean; `Voice` owns the devices and the models and
//! carries `Core`'s wishes out. Tests drive `Core` with recorded sound.

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{channel, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;

use crate::{
    echo::Echo,
    hear::{Ear, EarConfig, EarKind},
    mel::Resampler,
    mic::{level, Capture, Deaf, Refusal, Signal},
    say::{sentences, Manner, Mouth, MouthConfig, MouthKind, Speech},
    sound::{self, Source},
    speaker::{Played, Speaker},
    system::Aloud,
    turn::{Turn, Turns, FRAME},
    vad::Vad,
    wake::Wake,
    words::{
        answer, correct, filler_only, language, leading, plain, read, resolve_repair, stops,
        thinking_pause, unfinished, Answer, Correction, Question, Word,
    },
    Language, RATE,
};

/// How long after the wake phrase alone a request may follow.
const AWAKE: Duration = Duration::from_secs(8);
/// The choices for `Settings.stay`.
pub const STAYS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// The most terms `Voice::terms` keeps.
pub const TERMS: usize = 60;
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

#[derive(Clone, Debug)]
pub struct Settings {
    /// Where the model folders are.
    pub models: PathBuf,
    pub language: Language,
    /// A `Microphone::id`; the system's own when none.
    pub microphone: Option<String>,
    /// Wait for the wake phrase. Off, the microphone is open only while the
    /// key is held.
    pub wake: bool,
    /// The name alone wakes too, without the "Hey".
    pub alone: bool,
    /// How long after a request the next needs no phrase: one of `STAYS`.
    pub stay: Duration,
    /// Keep the microphone closed, whatever `wake` and the key say.
    pub muted: bool,
    pub manner: Manner,
    /// Words the recognizer gets wrong, put right in what is told.
    pub corrections: Vec<Correction>,
    /// Speech recognition engine (`EarKind::Auto` chooses Parakeet/Whisper by language).
    pub ear: EarKind,
    /// Text-to-speech engine (`MouthKind::Auto` chooses Kokoro EN+ZH / Supertonic 3).
    pub mouth: MouthKind,
    /// Optional local loopback ASR base URL (used by `EarKind::Qwen3Asr`).
    pub asr_url: Option<String>,
    /// Optional local loopback TTS base URL (used by `MouthKind::Qwen3Tts`).
    pub tts_url: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
        let models = home
            .map(|h| PathBuf::from(h).join(".hanzo/models/speech"))
            .filter(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from("/data/models/speech"));
        Settings {
            models,
            language: Language::En,
            microphone: None,
            wake: false,
            alone: false,
            stay: STAYS[1],
            muted: false,
            manner: Manner::default(),
            corrections: Vec::new(),
            ear: EarKind::Auto,
            mouth: MouthKind::Auto,
            asr_url: None,
            tts_url: None,
        }
    }
}

/// What voice tells the program it is part of.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The microphone was opened or closed.
    Listening(bool),
    /// Loudness in dB under full scale.
    Level(f32),
    Refused(Refusal),
    /// The microphone is heard again after a refusal.
    Back,
    Woke,
    /// The person began to speak.
    Started,
    /// The words so far of someone still speaking, about once a second. For
    /// showing only: more follows.
    Partial(String),
    /// The words at a pause. A decision may start on them.
    Early(String),
    /// They went on: throw away whatever `Early` began.
    Discard,
    /// The request.
    Said(String),
    Stop,
    Answer(Answer),
    /// A reply ended, cut off or not.
    Spoke {
        cut: bool,
    },
    /// Something failed that is not the microphone.
    Failed(String),
}

/// What voice is doing now, for the mic sign.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    /// The microphone is closed.
    #[default]
    Idle,
    /// The microphone is open.
    Listening,
    /// A reply is being spoken.
    Speaking,
    /// The microphone cannot be heard.
    Refused(Refusal),
}

/// A transcript asked for and the sound it is to be made from.
#[derive(Debug)]
pub struct Job {
    pub turn: u64,
    /// The same for every job of one stretch of speech: a later one takes an
    /// earlier one's place.
    pub speech: u64,
    pub sound: Vec<f32>,
}

#[derive(Debug)]
pub enum Effect {
    Tell(Event),
    Transcribe(Job),
    /// Read the words so far, where it takes nothing from a `Transcribe`.
    Glance(Job),
    /// Stop speaking at once.
    Quiet,
}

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
/// it does not write "hands up" for our name.
pub const PHRASE: [&str; 2] = ["Hey Hanzo", "Hanzo"];

/// "Hanzo", "Hanso", "Han zo", or without the h, as a French or Spanish
/// speaker says it.
const NAMES: [&str; 5] = ["anzo", "anso", "onzo", "andzo", "汉"];

/// Whether the recognizer wrote our name at the start.
pub fn named(text: &str) -> bool {
    let start: String = words(text).into_iter().take(4).collect();
    NAMES.iter().any(|name| start.contains(name))
}

/// Whether the utterance opens with our name, at most a greeting or a
/// hesitation before it: the name said alone, not one talked about.
fn opens_with_name(text: &str) -> bool {
    const BEFORE: [&str; 11] = [
        "hey", "hay", "hi", "a", "um", "uh", "euh", "oh", "ok", "okay", "eh",
    ];
    let words = words(text);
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
fn joined(language: Language, first: &str, rest: &str) -> String {
    let first = first
        .trim_end()
        .trim_end_matches(['.', ',', ';', '…', '。', '，']);
    let space = if language == Language::Zh { "" } else { " " };
    format!("{first}{space}{rest}")
}

/// What the recognizer is told to favour, what is on the screen ahead of the
/// lasting names.
fn hints(terms: &[String], names: &[String], wake: bool) -> Vec<String> {
    let phrase = PHRASE.iter().filter(|_| wake).map(|p| p.to_string());
    terms.iter().chain(names).cloned().chain(phrase).collect()
}

/// The request without the wake phrase in front of it.
fn unphrased(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let name = words.iter().take(3).position(|w| {
        let w = plain(w);
        w.starts_with("han") || w.starts_with("汉")
    });
    match name {
        Some(i) => words[i + 1..].join(" "),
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
            fast: false,
            glancing: false,
            glanced: 0,
        }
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

    /// Microphone sound at 16 kHz.
    pub fn sound(&mut self, sound: &[f32], now: Instant) -> Result<Vec<Effect>> {
        let clean = self.echo.heard(sound);
        self.frame.extend(clean);
        let mut effects = Vec::new();
        while self.frame.len() >= FRAME {
            let frame: Vec<f32> = self.frame.drain(..FRAME).collect();
            self.block(&frame, now, &mut effects)?;
        }
        effects.extend(self.tick(now));
        Ok(effects)
    }

    fn block(&mut self, frame: &[f32], now: Instant, effects: &mut Vec<Effect>) -> Result<()> {
        let speech = self.vad.speech(frame)?;
        self.lead.extend_from_slice(frame);
        let excess = self.lead.len().saturating_sub(13 * FRAME);
        self.lead.drain(..excess);
        let turn = self.turns.push(frame, speech);
        let waiting = self.wake.is_some() && !self.held;
        match turn {
            Some(Turn::Started) => {
                self.turn += 1;
                if self.speaking {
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
        let Some(current) = self
            .current
            .as_ref()
            .filter(|c| c.wanted && !c.only && !c.early && !c.over && !c.overheard(waiting))
        else {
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
        vec![Effect::Tell(Event::Partial(shown))]
    }

    /// `text` as it is shown: after the words it finishes, put right.
    fn shown(&self, follows: Option<u64>, text: String) -> String {
        let held = self
            .half
            .as_ref()
            .filter(|h| Some(h.turn) == follows)
            .map(|h| h.text.as_str());
        let text = resolve_repair(self.language, held, &text);
        correct(&text, &self.corrections)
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
                effects.push(Effect::Tell(Event::Early(self.shown(follows, text))));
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
        let text = correct(&text, &self.corrections);
        effects.push(Effect::Tell(Event::Said(text)));
    }
}

enum Command {
    Hold(bool),
    Mute(bool),
    Busy(bool),
    Names(Vec<String>),
    Terms(Vec<String>),
    Fed(Vec<f32>),
    Say(String),
    Ask {
        step: u64,
        aloud: bool,
        words: Option<String>,
    },
    Stop,
    Off,
}

enum Message {
    Command(Command),
    Mic(u64, Signal),
    /// From the speaker of this number, so a closed one is not heard.
    Played(u64, Played),
    /// What this computer is playing, at 16 kHz.
    System(Vec<f32>),
    /// A turn's words, and whether they were made faster than they were said.
    Words(u64, Result<String>, bool),
    Glanced(u64, Result<String>, bool),
    Spoken(u64, Made),
    /// The system's voice of this number has ended.
    Aloud(u64),
}

/// What became of the next piece of a reply.
enum Made {
    Sound(Speech),
    /// The speech model failed: what is left to say, and why.
    Rest(String, Language, String),
    Done,
}

/// Makes one reply a sentence at a time while it is `live`. Where the model
/// fails, hands back what is left.
fn make(
    text: &str,
    chosen: Language,
    live: impl Fn() -> bool,
    mut say: impl FnMut(&str, Language) -> Result<Speech>,
    mut out: impl FnMut(Made),
) {
    let written = language(text, chosen);
    let parts = sentences(text);
    for (i, sentence) in parts.iter().enumerate() {
        if !live() {
            break;
        }
        match say(sentence, written) {
            Ok(speech) => out(Made::Sound(speech)),
            Err(e) => {
                out(Made::Rest(parts[i..].join(" "), written, format!("{e:#}")));
                break;
            }
        }
    }
    out(Made::Done);
}

struct FromSpeaker(Played);

impl From<Played> for FromSpeaker {
    fn from(played: Played) -> Self {
        FromSpeaker(played)
    }
}

/// A `Signal` with the capture it came from, so a closed one is not heard.
struct FromMic(Signal);

impl From<Signal> for FromMic {
    fn from(signal: Signal) -> Self {
        FromMic(signal)
    }
}

/// Voice switched on. Dropping it switches it off and closes the devices.
pub struct Voice {
    to: Sender<Message>,
    state: Arc<Mutex<State>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Voice {
    /// Loads the models and starts. With `settings.wake` the microphone opens
    /// now; otherwise when the key goes down. `Event::Early` is what has been
    /// heard so far, `Event::Said` the request: give it to `Pilot::ask`, as
    /// typed words are.
    pub fn start(settings: Settings) -> Result<(Voice, Receiver<Event>)> {
        if settings.ear == EarKind::Auto && !settings.language.available() {
            anyhow::bail!("voice is not available in {} yet", settings.language.name());
        }
        let ear = Ear::open(EarConfig {
            kind: settings.ear,
            models: settings.models.clone(),
            language: settings.language,
            asr_url: settings.asr_url.clone(),
        })?;
        let mouth = Mouth::open(MouthConfig {
            kind: settings.mouth,
            models: settings.models.clone(),
            language: settings.language,
            tts_url: settings.tts_url.clone(),
        })?;
        let vad = Vad::new(&settings.models.join("vad/silero_vad.onnx"))?;
        let wake = settings
            .wake
            .then(|| Wake::new(&settings.models.join("kws"), settings.alone))
            .transpose()?;
        let mut core = Core::new(vad, wake, settings.language);
        core.stay(settings.stay);
        core.alone(settings.alone);
        core.corrections(settings.corrections.clone());
        let (to, from) = channel();
        let (events, told) = channel();
        let inner = to.clone();
        let state = Arc::new(Mutex::new(State::default()));
        let shown = state.clone();
        let thread = thread::Builder::new().name("voice".into()).spawn(move || {
            Running::new(settings, core, ear, mouth, inner, events, shown).run(from)
        })?;
        Ok((
            Voice {
                to,
                state,
                thread: Some(thread),
            },
            told,
        ))
    }

    fn send(&self, command: Command) {
        let _ = self.to.send(Message::Command(command));
    }

    pub fn hold(&self, held: bool) {
        self.send(Command::Hold(held));
    }

    /// Close the microphone until unmuted. Replies are still spoken.
    pub fn mute(&self, muted: bool) {
        self.send(Command::Mute(muted));
    }

    pub fn busy(&self, busy: bool) {
        self.send(Command::Busy(busy));
    }

    /// The lasting words to favour: the person's own and app names.
    pub fn names(&self, names: Vec<String>) {
        self.send(Command::Names(names));
    }

    /// Words on the screen now, favoured ahead of `names`; the first `TERMS`
    /// are kept. Each call replaces the last.
    pub fn terms(&self, mut terms: Vec<String>) {
        terms.truncate(TERMS);
        self.send(Command::Terms(terms));
    }

    /// Sound from another computer's microphone, 16 kHz mono. From the first of
    /// it on, this computer's microphone is left closed: the person is there.
    pub fn feed(&self, sound: Vec<f32>) {
        self.send(Command::Fed(sound));
    }

    pub fn say(&self, text: impl Into<String>) {
        self.send(Command::Say(text.into()));
    }

    /// A step waits for the person. `words` is spoken first; only speech that
    /// begins after it may answer. `aloud` is the pilot's word on whether a
    /// spoken yes may allow this step.
    pub fn ask(&self, step: u64, aloud: bool, words: Option<String>) {
        self.send(Command::Ask { step, aloud, words });
    }

    /// Stops speaking and drops the open question.
    pub fn hush(&self) {
        self.send(Command::Stop);
    }

    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    /// Closes the microphone and the speaker.
    pub fn stop(self) {}
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.send(Command::Off);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How often a lost microphone is tried again, and how long an open one may
/// deliver nothing before it counts as lost.
const RETRY: Duration = Duration::from_secs(1);
const MUTE: Duration = Duration::from_secs(2);

struct Open {
    _capture: Capture,
    /// Everything this computer plays, so none of it is heard as the person.
    /// Absent where the system does not give it.
    _system: Option<cpal::Stream>,
    resampler: Resampler,
    name: String,
    id: u64,
    last: Instant,
}

type Jobs = Mutex<Receiver<(Job, Vec<String>)>>;

/// Makes words of jobs until voice is off. A job another has taken the place of
/// while it waited is left out.
fn hearing(ear: &Ear, queue: &Jobs, back: &Sender<Message>) {
    let mut waiting: Vec<(Job, Vec<String>)> = Vec::new();
    loop {
        {
            let Ok(queue) = queue.lock() else {
                return;
            };
            if waiting.is_empty() {
                let Ok(job) = queue.recv() else {
                    return;
                };
                waiting.push(job);
            }
            waiting.extend(queue.try_iter());
        }
        let (job, names) = waiting.remove(0);
        if waiting.iter().any(|(later, _)| later.speech == job.speech) {
            continue;
        }
        let began = Instant::now();
        let words = ear.hear(&job.sound, &names);
        let fast = faster(began, &job.sound);
        let _ = back.send(Message::Words(job.turn, words, fast));
    }
}

/// Whether work on `sound` begun then took less time than the sound does.
fn faster(began: Instant, sound: &[f32]) -> bool {
    began.elapsed().as_secs_f32() < sound.len() as f32 / RATE as f32
}

struct Running {
    settings: Settings,
    core: Core,
    to: Sender<Message>,
    events: Sender<Event>,
    state: Arc<Mutex<State>>,
    jobs: Sender<(Job, Vec<String>)>,
    glances: Sender<(Job, Vec<String>)>,
    replies: Sender<(u64, String)>,
    names: Vec<String>,
    terms: Vec<String>,
    open: Option<Open>,
    captures: u64,
    refusal: Option<Refusal>,
    retry: Option<Instant>,
    /// The sound comes from another computer.
    fed: bool,
    deaf: Deaf,
    speaker: Option<Speaker>,
    /// The number of the speaker last opened, and how often this reply has
    /// moved to another.
    speakers: u64,
    moves: u32,
    /// What the speech model could not say, and the system voice saying it.
    rest: Option<(String, Language, String)>,
    aloud: Option<(u64, Aloud)>,
    alouds: u64,
    /// Advanced when a reply is cut, so what is still being made is dropped.
    reply: Arc<AtomicU64>,
    making: usize,
    asking: Option<(u64, bool)>,
    held: bool,
    muted: bool,
    /// The system's own sound has been heard, so it is the echo reference and
    /// the reply on its way to the speaker is not. A system that refuses the
    /// tap hands out silence, which leaves the reply as the reference.
    system: bool,
    metered: usize,
}

impl Running {
    fn new(
        settings: Settings,
        core: Core,
        ear: Ear,
        mouth: Mouth,
        to: Sender<Message>,
        events: Sender<Event>,
        state: Arc<Mutex<State>>,
    ) -> Self {
        let (jobs, queue) = channel::<(Job, Vec<String>)>();
        let back = to.clone();
        let ear = Arc::new(ear);
        let queue = Arc::new(Mutex::new(queue));
        // Two, so the decode at the last pause does not wait behind one begun
        // at an earlier pause.
        for _ in 0..2 {
            let (ear, queue, back) = (ear.clone(), queue.clone(), back.clone());
            thread::spawn(move || hearing(&ear, &queue, &back));
        }
        // Its own thread, so a finished turn never waits behind a glance.
        let (glances, queue) = channel::<(Job, Vec<String>)>();
        let back = to.clone();
        thread::spawn(move || {
            for (job, names) in queue {
                let began = Instant::now();
                let words = ear.glance(&job.sound, &names);
                let fast = faster(began, &job.sound);
                let _ = back.send(Message::Glanced(job.turn, words, fast));
            }
        });
        let reply = Arc::new(AtomicU64::new(0));
        let (replies, queue) = channel::<(u64, String)>();
        let back = to.clone();
        let current = reply.clone();
        let (manner, chosen) = (settings.manner, settings.language);
        thread::spawn(move || {
            for (reply, text) in queue {
                make(
                    &text,
                    chosen,
                    || current.load(Ordering::SeqCst) == reply,
                    |sentence, written| mouth.say(sentence, written, manner),
                    |made| {
                        let _ = back.send(Message::Spoken(reply, made));
                    },
                );
            }
        });
        Running {
            muted: settings.muted,
            system: false,
            settings,
            core,
            to,
            events,
            state,
            jobs,
            glances,
            replies,
            names: Vec::new(),
            terms: Vec::new(),
            open: None,
            captures: 0,
            refusal: None,
            retry: None,
            fed: false,
            deaf: Deaf::default(),
            speaker: None,
            speakers: 0,
            moves: 0,
            rest: None,
            aloud: None,
            alouds: 0,
            reply,
            making: 0,
            asking: None,
            held: false,
            metered: 0,
        }
    }

    fn tell(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn show(&self) {
        let speaking = self.speaking();
        let mut state = lock(&self.state);
        let listening = self.open.is_some() || self.fed;
        *state = match (&self.refusal, speaking, listening) {
            (Some(refusal), ..) => State::Refused(refusal.clone()),
            (None, true, _) => State::Speaking,
            (None, false, true) => State::Listening,
            (None, false, false) => State::Idle,
        };
    }

    /// A reply is being made or heard.
    fn speaking(&self) -> bool {
        self.making > 0
            || self.aloud.is_some()
            || self.speaker.as_ref().is_some_and(Speaker::playing)
    }

    /// Takes the next of the microphone's sound, at 16 kHz.
    fn hear(&mut self, sound: &[f32], now: Instant) {
        if self.deaf.hears(sound, 3 * RATE as usize) {
            // Sound from another computer has no device here to name.
            let name = self.open.as_ref().map(|o| o.name.clone());
            let refusal = Refusal::Silent(name.unwrap_or_default());
            self.refusal = Some(refusal.clone());
            self.tell(Event::Refused(refusal));
        } else if self.refusal.is_some() && level(sound) > -100.0 {
            self.refusal = None;
            self.tell(Event::Back);
        }
        self.metered += sound.len();
        if self.metered >= RATE as usize / 10 {
            self.metered = 0;
            self.tell(Event::Level(level(sound)));
        }
        let effects = self.core.sound(sound, now);
        self.apply(effects);
    }

    fn listening(&self) -> bool {
        !self.muted && (self.settings.wake || self.held)
    }

    fn open(&mut self) {
        if self.open.is_some() || self.fed || !self.listening() {
            return;
        }
        self.captures += 1;
        let id = self.captures;
        let (to, from) = channel::<FromMic>();
        match Capture::open(self.settings.microphone.as_deref(), to) {
            Ok(capture) => {
                let back = self.to.clone();
                thread::spawn(move || {
                    for FromMic(signal) in from {
                        if back.send(Message::Mic(id, signal)).is_err() {
                            break;
                        }
                    }
                });
                let back = self.to.clone();
                let system = sound::played(Source::Microphone, move |heard| {
                    let _ = back.send(Message::System(heard));
                });
                self.system = false;
                self.open = Some(Open {
                    _system: system.ok(),
                    resampler: Resampler::new(capture.rate, RATE),
                    name: capture.name.clone(),
                    _capture: capture,
                    id,
                    last: Instant::now(),
                });
                self.retry = None;
                self.deaf = Deaf::default();
                self.tell(Event::Listening(true));
                if self.refusal.take().is_some() {
                    self.tell(Event::Back);
                }
            }
            Err(refusal) => self.lost(refusal),
        }
    }

    fn close(&mut self) {
        self.retry = None;
        if self.open.take().is_some() {
            self.tell(Event::Listening(false));
        }
    }

    fn lost(&mut self, refusal: Refusal) {
        self.close();
        if self.refusal.replace(refusal.clone()).is_none() {
            self.tell(Event::Refused(refusal));
        }
        self.retry = Some(Instant::now() + RETRY);
    }

    fn quiet(&mut self) {
        let was = self.speaking() || self.rest.is_some();
        self.reply.fetch_add(1, Ordering::SeqCst);
        self.making = 0;
        self.rest = None;
        self.aloud = None;
        if let Some(speaker) = &self.speaker {
            speaker.cut();
        }
        self.core.speaking(false);
        if was {
            self.spoke(true);
        }
    }

    fn spoke(&mut self, cut: bool) {
        if let Some((step, aloud)) = self.asking.take() {
            self.core.asked(step, aloud, Instant::now());
        }
        self.tell(Event::Spoke { cut });
    }

    /// Opens the system's speaker under a new number.
    fn speaker(&mut self) -> Result<Speaker, Refusal> {
        self.speakers += 1;
        let id = self.speakers;
        let (to, from) = channel::<FromSpeaker>();
        let back = self.to.clone();
        thread::spawn(move || {
            for FromSpeaker(played) in from {
                if back.send(Message::Played(id, played)).is_err() {
                    break;
                }
            }
        });
        Speaker::open(to)
    }

    /// The speaker was unplugged or changed: the reply goes on at the new one.
    fn moved(&mut self, refusal: Refusal) {
        let Some(old) = self.speaker.take() else {
            return;
        };
        let playing = old.playing();
        let (sound, rate) = old.rest();
        drop(old);
        if sound.is_empty() && self.making == 0 {
            if playing {
                self.drained();
            }
            return;
        }
        self.moves += 1;
        // A speaker that fails as soon as it opens is not tried for ever.
        match (self.moves <= 3).then(|| self.speaker()) {
            Some(Ok(speaker)) => {
                if !sound.is_empty() {
                    speaker.play(&sound, rate);
                }
                self.speaker = Some(speaker);
            }
            _ => {
                // With the speaker gone, `quiet` tells only of what is still being made.
                let told = self.speaking() || self.rest.is_some();
                self.quiet();
                if !told {
                    self.spoke(true);
                }
                self.tell(Event::Failed(format!("the speaker was lost: {refusal}")));
            }
        }
    }

    /// Nothing more is being made or played: what the model could not say goes
    /// to the system's voice, or the reply is over.
    fn drained(&mut self) {
        if self.speaking() {
            return;
        }
        if let Some((text, written, why)) = self.rest.take() {
            self.alouds += 1;
            let (to, id) = (self.to.clone(), self.alouds);
            let done = move || {
                let _ = to.send(Message::Aloud(id));
            };
            match Aloud::start(&text, written, done) {
                Ok(aloud) => {
                    self.aloud = Some((id, aloud));
                    return;
                }
                Err(_) => self.tell(Event::Failed(format!("could not speak: {why}"))),
            }
        }
        self.core.speaking(false);
        self.spoke(false);
    }

    fn say(&mut self, text: String) {
        if self.speaker.is_none() {
            match self.speaker() {
                Ok(speaker) => self.speaker = Some(speaker),
                Err(e) => return self.tell(Event::Failed(format!("cannot speak: {e}"))),
            }
        }
        // A new reply takes over from the system's voice.
        self.aloud = None;
        self.rest = None;
        self.moves = 0;
        self.making += 1;
        self.core.speaking(true);
        self.core.reply(&text);
        let _ = self.replies.send((self.reply.load(Ordering::SeqCst), text));
    }

    fn apply(&mut self, effects: Result<Vec<Effect>>) {
        match effects {
            Ok(effects) => {
                for effect in effects {
                    match effect {
                        Effect::Tell(event) => {
                            if event == Event::Stop {
                                self.asking = None;
                            }
                            self.tell(event);
                        }
                        Effect::Quiet => self.quiet(),
                        Effect::Transcribe(job) => {
                            let hints = hints(&self.terms, &self.names, self.settings.wake);
                            let _ = self.jobs.send((job, hints));
                        }
                        Effect::Glance(job) => {
                            let hints = hints(&self.terms, &self.names, self.settings.wake);
                            let _ = self.glances.send((job, hints));
                        }
                    }
                }
            }
            Err(e) => self.tell(Event::Failed(format!("{e:#}"))),
        }
    }

    fn run(mut self, from: Receiver<Message>) {
        self.open();
        self.show();
        loop {
            // Waits for something to happen; wakes on its own only while a
            // microphone is open or awaited, or words wait to be finished.
            let due = self.core.due();
            let due = due.map(|at| at.saturating_duration_since(Instant::now()).min(RETRY));
            let waking = self.open.is_some() || self.retry.is_some();
            let message = match due.or(waking.then_some(RETRY)) {
                Some(wait) => from.recv_timeout(wait),
                None => from.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let now = Instant::now();
            let effects = self.core.tick(now);
            self.apply(Ok(effects));
            match message {
                Ok(Message::Command(command)) => match command {
                    Command::Off => break,
                    Command::Hold(held) => {
                        self.held = held;
                        if held {
                            self.open();
                        }
                        let effects = self.core.hold(held, now);
                        self.apply(effects);
                        if !self.listening() {
                            self.close();
                        }
                    }
                    Command::Mute(muted) => {
                        self.muted = muted;
                        if muted {
                            self.held = false;
                            let effects = self.core.hold(false, now);
                            self.apply(effects);
                            self.core.forget();
                            self.close();
                            self.refusal = None;
                        } else {
                            self.open();
                        }
                    }
                    Command::Busy(busy) => self.core.busy(busy),
                    Command::Names(names) => self.names = names,
                    Command::Terms(terms) => self.terms = terms,
                    Command::Fed(sound) if !self.muted => {
                        if !std::mem::replace(&mut self.fed, true) {
                            self.close();
                            self.retry = None;
                            self.refusal = None;
                        }
                        self.hear(&sound, now);
                    }
                    Command::Fed(_) => {}
                    Command::Say(text) => self.say(text),
                    Command::Ask { step, aloud, words } => {
                        self.core.unasked();
                        match words {
                            Some(words) => {
                                self.asking = Some((step, aloud));
                                self.say(words);
                            }
                            None => self.core.asked(step, aloud, now),
                        }
                    }
                    Command::Stop => {
                        self.asking = None;
                        self.core.unasked();
                        self.core.forget();
                        self.quiet();
                    }
                },
                Ok(Message::Mic(id, signal)) => {
                    let Some(open) = self.open.as_mut().filter(|o| o.id == id) else {
                        continue;
                    };
                    match signal {
                        Signal::Lost(refusal) => self.lost(refusal),
                        Signal::Sound(sound) => {
                            open.last = now;
                            let sound = open.resampler.push(&sound);
                            self.hear(&sound, now);
                        }
                    }
                }
                Ok(Message::Played(id, _)) if id != self.speakers => {}
                Ok(Message::Played(_, Played::Sound(sound))) => {
                    if !(self.system && self.open.is_some()) {
                        self.core.played(&sound);
                    }
                }
                Ok(Message::System(sound)) => {
                    self.system |= sound.iter().any(|&s| s != 0.0);
                    if self.system && self.open.is_some() {
                        self.core.played(&sound);
                    }
                }
                Ok(Message::Played(_, Played::Lost(refusal))) => self.moved(refusal),
                Ok(Message::Played(_, Played::Done)) => self.drained(),
                Ok(Message::Words(turn, words, fast)) => {
                    self.core.pace(fast);
                    match words {
                        Ok(words) => {
                            let effects = self.core.transcribed(turn, words, now);
                            self.apply(Ok(effects));
                        }
                        Err(e) => {
                            let effects = self.core.failed(turn, now);
                            self.apply(Ok(effects));
                            self.tell(Event::Failed(format!("could not transcribe: {e:#}")));
                        }
                    }
                }
                Ok(Message::Glanced(turn, words, fast)) => {
                    self.core.pace(fast);
                    // Words that failed here are asked for again at the pause.
                    let effects = self.core.glanced(turn, words.unwrap_or_default());
                    self.apply(Ok(effects));
                }
                Ok(Message::Spoken(reply, made)) => {
                    if reply != self.reply.load(Ordering::SeqCst) {
                        continue;
                    }
                    match made {
                        Made::Sound(speech) => {
                            if let Some(speaker) = &self.speaker {
                                speaker.play(&speech.sound, speech.rate);
                            }
                        }
                        Made::Rest(text, written, why) => {
                            self.rest = Some(match self.rest.take() {
                                Some((before, first, why)) => {
                                    (format!("{before} {text}"), first, why)
                                }
                                None => (text, written, why),
                            });
                        }
                        Made::Done => {
                            self.making = self.making.saturating_sub(1);
                            self.drained();
                        }
                    }
                }
                Ok(Message::Aloud(id)) => {
                    // One that was cut off is no longer waited for.
                    if let Some((_, aloud)) = self.aloud.take_if(|(current, _)| *current == id) {
                        if !aloud.finish() {
                            let why = "the system's voice failed".to_string();
                            self.tell(Event::Failed(format!("could not speak: {why}")));
                        }
                        self.drained();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if self
                .open
                .as_ref()
                .is_some_and(|o| now.duration_since(o.last) > MUTE)
            {
                self.lost(Refusal::Unplugged);
            }
            if self.retry.is_some_and(|at| Instant::now() >= at) {
                self.open();
            }
            self.show();
        }
        self.close();
        self.show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wake_phrase_is_not_part_of_the_request() {
        assert_eq!(unphrased("Hey Hanzo, open Zed."), "open Zed.");
        assert_eq!(unphrased("Hey, Hanso open Zed"), "open Zed");
        assert_eq!(unphrased("open my files"), "open my files");
        assert_eq!(unphrased("Hey Hanzo."), "");
    }

    #[test]
    fn the_name_alone_counts_only_where_it_opens() {
        for said in [
            "Hanzo, open Zed.",
            "Um, Hanso open Zed",
            "Hey Hanzo.",
            "Han zo, stop",
            "汉佐打开",
        ] {
            assert!(opens_with_name(said), "{said}");
        }
        for said in ["I told Hanzo about it", "the Hanzo app", "open my files"] {
            assert!(!opens_with_name(said), "{said}");
        }
    }

    #[test]
    fn halves_are_one_sentence() {
        assert_eq!(
            joined(Language::En, "Show me.", "The files."),
            "Show me The files."
        );
        assert_eq!(joined(Language::Zh, "给我看。", "文件"), "给我看文件");
    }

    #[test]
    fn what_is_on_the_screen_is_favoured_first() {
        let (terms, names) = (vec!["Kowalski".to_string()], vec!["Zed".to_string()]);
        assert_eq!(hints(&terms, &names, false), ["Kowalski", "Zed"]);
        assert_eq!(
            hints(&terms, &names, true),
            ["Kowalski", "Zed", "Hey Hanzo", "Hanzo"]
        );
    }

    #[test]
    fn what_the_model_cannot_say_is_handed_back_whole() {
        let mut out = Vec::new();
        let mut asked = 0;
        make(
            "One is here. Two is here. Three is here.",
            Language::En,
            || true,
            |_, _| {
                asked += 1;
                if asked == 1 {
                    Ok(Speech {
                        sound: vec![0.0],
                        rate: RATE,
                    })
                } else {
                    Err(anyhow::anyhow!("broken"))
                }
            },
            |made| {
                out.push(match made {
                    Made::Sound(_) => "sound".to_string(),
                    Made::Rest(text, ..) => text,
                    Made::Done => "done".to_string(),
                })
            },
        );
        assert_eq!(out, ["sound", "Two is here. Three is here.", "done"]);
    }

    #[test]
    fn settings_default_uses_auto_engines() {
        let settings = Settings::default();
        assert_eq!(settings.language, Language::En);
        assert_eq!(settings.ear, EarKind::Auto);
        assert_eq!(settings.mouth, MouthKind::Auto);
        assert!(settings.asr_url.is_none());
        assert!(settings.tts_url.is_none());
    }
}
