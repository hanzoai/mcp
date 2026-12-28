//! Voice as a whole. `Core` decides what each block of sound, each key press
//! and each transcript mean; `Voice` owns the devices and the models and
//! carries `Core`'s wishes out. Tests drive `Core` with recorded sound.

use std::{
    path::PathBuf,
    sync::{
        mpsc::{channel, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;

use crate::{
    echo::Echo,
    hear::Ear,
    mel::Resampler,
    mic::{level, Capture, Deaf, Refusal, Signal},
    say::{sentences, Manner, Mouth, Speech},
    sound::{self, Source},
    speaker::{Played, Speaker},
    turn::{Turn, Turns, FRAME},
    vad::Vad,
    wake::Wake,
    words::{answer, leading, plain, read, stops, Answer, Question, Word},
    Language, RATE,
};

/// How long after the wake phrase, or a request, another may follow without it.
const AWAKE: Duration = Duration::from_secs(8);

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
    /// Keep the microphone closed, whatever `wake` and the key say.
    pub muted: bool,
    pub manner: Manner,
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

/// Whether the recognizer wrote our name at the start: "Hanzo", "Hanso",
/// "Han zo", or without the h, as a French or Spanish speaker says it.
pub fn named(text: &str) -> bool {
    let start: String = words(text).into_iter().take(4).collect();
    ["anzo", "anso", "onzo", "andzo", "汉"]
        .iter()
        .any(|name| start.contains(name))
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
        }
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
            self.turns.clear();
            self.vad.reset();
            self.current = None;
            if self.speaking {
                effects.push(Effect::Quiet);
            }
        } else if let Some(Turn::Ended(sound)) = self.turns.finish() {
            self.end(sound, now, &mut effects)?;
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
                let awake = self.awake.take().is_some_and(|until| now < until);
                let wanted =
                    self.held || awake || self.speaking || self.busy || self.question.is_some();
                self.current = Some(Current {
                    turn: self.turn,
                    speech: self.turn,
                    began: now.checked_sub(Duration::from_millis(96)).unwrap_or(now),
                    early: false,
                    wanted,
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
                    Some(Turn::Ended(sound)) => self.end(sound, now, effects)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn woke(&mut self, effects: &mut Vec<Effect>) {
        if let Some(current) = &mut self.current {
            current.woke = true;
            current.wanted = true;
            effects.push(Effect::Tell(Event::Woke));
        }
    }

    fn end(&mut self, sound: Vec<f32>, now: Instant, effects: &mut Vec<Effect>) -> Result<()> {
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
            let overheard = pending.overheard || (pending.woke && !pending.direct && !named(&text));
            let over = pending.over;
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
            } else if !text.is_empty() && !overheard && !own {
                effects.push(Effect::Tell(Event::Early(text)));
            }
            return effects;
        }
        self.settle(turn, now, &mut effects);
        effects
    }

    fn stop(&mut self, effects: &mut Vec<Effect>) {
        self.question = None;
        effects.push(Effect::Tell(Event::Stop));
        effects.push(Effect::Quiet);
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
        let pending = self.pending.remove(at);
        let mut text = pending.text.unwrap_or_default();
        // The keyword model also answers to names that only sound alike; the
        // recognizer has to have written ours too.
        let woke = pending.woke && (pending.direct || named(&text));
        let overheard = pending.overheard || (pending.woke && !woke);
        let own = pending.over && self.own(&text);
        if woke {
            text = unphrased(&text);
            if plain(&text).is_empty() {
                self.awake = Some(now + AWAKE);
                return;
            }
        }
        if plain(&text).is_empty() {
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
            (None, Some(_)) => return,
            (None, None) if overheard || own => None,
            (None, None) => {
                // The next request may follow without the phrase.
                if self.wake.is_some() {
                    self.awake = Some(now + AWAKE);
                }
                return effects.push(Effect::Tell(Event::Said(text)));
            }
        };
        // A yes or no is an answer or nothing, never a request.
        let began = pending.began.unwrap_or(now);
        if let Some(a) = word.and_then(|word| answer(&mut self.question, word, began)) {
            effects.push(Effect::Tell(Event::Answer(a)));
        }
    }
}

enum Command {
    Hold(bool),
    Mute(bool),
    Busy(bool),
    Names(Vec<String>),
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
    Played(Played),
    /// What this computer is playing, at 16 kHz.
    System(Vec<f32>),
    Words(u64, Result<String>),
    Spoken(u64, Result<Option<Speech>>),
}

impl From<Played> for Message {
    fn from(played: Played) -> Self {
        Message::Played(played)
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
        if !settings.language.available() {
            anyhow::bail!("voice is not available in {} yet", settings.language.name());
        }
        let ear = Ear::new(&settings.models, settings.language)?;
        let mouth = Mouth::new(&settings.models, settings.language)?;
        let vad = Vad::new(&settings.models.join("vad/silero_vad.onnx"))?;
        let wake = settings
            .wake
            .then(|| Wake::new(&settings.models.join("kws")))
            .transpose()?;
        let core = Core::new(vad, wake, settings.language);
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

    /// The person's own words, app names and names on the screen.
    pub fn names(&self, names: Vec<String>) {
        self.send(Command::Names(names));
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
        let words = ear.hear(&job.sound, &names);
        let _ = back.send(Message::Words(job.turn, words));
    }
}

struct Running {
    settings: Settings,
    core: Core,
    to: Sender<Message>,
    events: Sender<Event>,
    state: Arc<Mutex<State>>,
    jobs: Sender<(Job, Vec<String>)>,
    replies: Sender<(u64, String)>,
    names: Vec<String>,
    open: Option<Open>,
    captures: u64,
    refusal: Option<Refusal>,
    retry: Option<Instant>,
    /// The sound comes from another computer.
    fed: bool,
    deaf: Deaf,
    speaker: Option<Speaker>,
    /// Advanced when a reply is cut, so what is still being made is dropped.
    reply: std::sync::Arc<std::sync::atomic::AtomicU64>,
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
        use std::sync::atomic::{AtomicU64, Ordering};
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
        let reply = std::sync::Arc::new(AtomicU64::new(0));
        let (replies, queue) = channel::<(u64, String)>();
        let back = to.clone();
        let current = reply.clone();
        let manner = settings.manner;
        thread::spawn(move || {
            for (reply, text) in queue {
                for sentence in sentences(&text) {
                    if current.load(Ordering::SeqCst) != reply {
                        break;
                    }
                    let speech = mouth.say(&sentence, manner).map(Some);
                    let _ = back.send(Message::Spoken(reply, speech));
                }
                let _ = back.send(Message::Spoken(reply, Ok(None)));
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
            replies,
            names: Vec::new(),
            open: None,
            captures: 0,
            refusal: None,
            retry: None,
            fed: false,
            deaf: Deaf::default(),
            speaker: None,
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
        let speaking = self.making > 0 || self.speaker.as_ref().is_some_and(Speaker::playing);
        let mut state = lock(&self.state);
        let listening = self.open.is_some() || self.fed;
        *state = match (&self.refusal, speaking, listening) {
            (Some(refusal), ..) => State::Refused(refusal.clone()),
            (None, true, _) => State::Speaking,
            (None, false, true) => State::Listening,
            (None, false, false) => State::Idle,
        };
    }

    /// Takes the next of the microphone's sound, at 16 kHz.
    fn hear(&mut self, sound: &[f32], now: Instant) {
        if self.deaf.hears(sound, 3 * RATE as usize) {
            self.refusal = Some(Refusal::Silent);
            self.tell(Event::Refused(Refusal::Silent));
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
        use std::sync::atomic::Ordering;
        let was = self.making > 0 || self.speaker.as_ref().is_some_and(Speaker::playing);
        self.reply.fetch_add(1, Ordering::SeqCst);
        self.making = 0;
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

    fn say(&mut self, text: String) {
        use std::sync::atomic::Ordering;
        if self.speaker.is_none() {
            match Speaker::open(self.to.clone()) {
                Ok(speaker) => self.speaker = Some(speaker),
                Err(e) => return self.tell(Event::Failed(format!("cannot speak: {e}"))),
            }
        }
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
                            let mut names = self.names.clone();
                            if self.settings.wake {
                                names.extend(PHRASE.map(String::from));
                            }
                            let _ = self.jobs.send((job, names));
                        }
                    }
                }
            }
            Err(e) => self.tell(Event::Failed(format!("{e:#}"))),
        }
    }

    fn run(mut self, from: Receiver<Message>) {
        use std::sync::atomic::Ordering;
        self.open();
        self.show();
        loop {
            // Waits for something to happen; wakes on its own only while a
            // microphone is open or awaited.
            let message = if self.open.is_some() || self.retry.is_some() {
                from.recv_timeout(RETRY)
            } else {
                from.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            let now = Instant::now();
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
                            self.close();
                            self.refusal = None;
                        } else {
                            self.open();
                        }
                    }
                    Command::Busy(busy) => self.core.busy(busy),
                    Command::Names(names) => self.names = names,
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
                Ok(Message::Played(Played::Sound(sound))) => {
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
                Ok(Message::Played(Played::Lost(refusal))) => {
                    self.quiet();
                    self.speaker = None;
                    self.tell(Event::Failed(format!("the speaker was lost: {refusal}")));
                }
                Ok(Message::Played(Played::Done)) => {
                    if self.making == 0 {
                        self.core.speaking(false);
                        self.spoke(false);
                    }
                }
                Ok(Message::Words(turn, words)) => match words {
                    Ok(words) => {
                        let effects = self.core.transcribed(turn, words, now);
                        self.apply(Ok(effects));
                    }
                    Err(e) => self.tell(Event::Failed(format!("could not transcribe: {e:#}"))),
                },
                Ok(Message::Spoken(reply, speech)) => {
                    if reply != self.reply.load(Ordering::SeqCst) {
                        continue;
                    }
                    match speech {
                        Ok(Some(speech)) => {
                            if let Some(speaker) = &self.speaker {
                                speaker.play(&speech.sound, speech.rate);
                            }
                        }
                        Ok(None) => {
                            self.making = self.making.saturating_sub(1);
                            let playing = self.speaker.as_ref().is_some_and(Speaker::playing);
                            if self.making == 0 && !playing {
                                self.core.speaking(false);
                                self.spoke(false);
                            }
                        }
                        Err(e) => self.tell(Event::Failed(format!("could not speak: {e:#}"))),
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
}
