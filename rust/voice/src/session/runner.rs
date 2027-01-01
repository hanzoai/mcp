//! Live audio I/O worker loop (`Running`), transcription worker pool (`hearing`),
//! and sentence-streaming TTS scheduler (`make`).

use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{channel, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;

use crate::{
    denoise::DenoiseMode,
    hear::Ear,
    mel::Resampler,
    mic::{level, Capture, Deaf, Refusal, Signal},
    say::{sentences, Mouth, Speech},
    sound::{self, Source},
    speaker::{Played, Speaker},
    system::Aloud,
    words::language,
    Language, RATE,
};

use super::{core::hints, lock, Core, Effect, Event, Job, Settings, State};

/// How often a lost microphone is tried again, and how long an open one may
/// deliver nothing before it counts as lost.
const RETRY: Duration = Duration::from_secs(1);
const MUTE: Duration = Duration::from_secs(2);

pub(super) enum Command {
    Hold(bool),
    Mute(bool),
    Busy(bool),
    Denoise(DenoiseMode),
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

pub(super) enum Message {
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
pub(super) enum Made {
    Sound(Speech),
    /// The speech model failed: what is left to say, and why.
    Rest(String, Language, String),
    Done,
}

/// Makes one reply a sentence at a time while it is `live`. Where the model
/// fails, hands back what is left.
pub(super) fn make(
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

pub(super) struct Running {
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
    pub(super) fn new(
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

    pub(super) fn run(mut self, from: Receiver<Message>) {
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
                    Command::Denoise(mode) => self.core.denoise(mode),
                    Command::Names(names) => {
                        self.names = names;
                        self.core
                            .set_bias_terms(self.terms.iter().chain(self.names.iter()).cloned());
                    }
                    Command::Terms(terms) => {
                        self.terms = terms;
                        self.core
                            .set_bias_terms(self.terms.iter().chain(self.names.iter()).cloned());
                    }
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
