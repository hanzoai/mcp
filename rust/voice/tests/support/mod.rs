//! Shared by the tests that need the speech models: where they are, speech
//! made by our own voice, and a room a `Core` listens in.

#![allow(dead_code)]

use std::{
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};

use hanzo_voice::{
    mel::resample,
    say::{Manner, Mouth},
    session::{Core, Effect, Event, Job},
    turn::FRAME,
    vad::Vad,
    wake::Wake,
    Language, RATE,
};

/// The folder `Settings.models` names.
pub fn models() -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    home.map(|h| PathBuf::from(h).join(".hanzo/models/speech"))
        .into_iter()
        .chain([PathBuf::from("/data/models/speech")])
        .find(|dir| dir.join("vad/silero_vad.onnx").exists())
        .expect("these tests need the speech models in ~/.hanzo/models/speech")
}

/// `text` spoken by the English voice, at 16 kHz.
pub fn spoken(text: &str) -> Vec<f32> {
    static MOUTH: OnceLock<std::sync::Mutex<Mouth>> = OnceLock::new();
    let mouth = MOUTH.get_or_init(|| {
        std::sync::Mutex::new(Mouth::new(&models(), Language::En).expect("the English voice"))
    });
    let speech = mouth
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .say(text, Language::En, Manner::default())
        .expect("speech");
    resample(&speech.sound, speech.rate, RATE)
}

/// One sentence, made once; which words are in it does not matter where the
/// test writes the transcript itself.
pub fn sentence() -> &'static [f32] {
    static SOUND: OnceLock<Vec<f32>> = OnceLock::new();
    SOUND.get_or_init(|| trimmed(spoken("Please open the calendar on my computer.")))
}

/// Without the silence the voice leaves at both ends, so a test's pauses are
/// as long as it says.
fn trimmed(sound: Vec<f32>) -> Vec<f32> {
    let loud: Vec<bool> = sound
        .chunks(320)
        .map(|c| c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32 > 1e-4)
        .collect();
    let from = loud.iter().position(|&l| l).expect("speech") * 320;
    let to = (loud.iter().rposition(|&l| l).expect("speech") + 1) * 320;
    sound[from..to.min(sound.len())].to_vec()
}

/// A quiet room, which is not digital zero.
pub fn quiet(ms: usize) -> Vec<f32> {
    let mut seed = 0x2545_f491u32;
    (0..ms * RATE as usize / 1000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 6e-4
        })
        .collect()
}

pub struct Room {
    pub core: Core,
    pub now: Instant,
}

impl Room {
    /// As while a step runs, so what is heard is wanted without a key.
    pub fn new() -> Self {
        let mut room = Self::with(false);
        room.core.busy(true);
        room
    }

    /// Waiting for the wake phrase when `wake`.
    pub fn with(wake: bool) -> Self {
        let models = models();
        let vad = Vad::new(&models.join("vad/silero_vad.onnx")).expect("vad");
        let wake = wake.then(|| Wake::new(&models.join("kws"), false).expect("the wake model"));
        Room {
            core: Core::new(vad, wake, Language::En),
            now: Instant::now(),
        }
    }

    /// Waiting for the name, said alone or with "Hey".
    pub fn alone() -> Self {
        let mut room = Self::with(true);
        let models = models();
        let vad = Vad::new(&models.join("vad/silero_vad.onnx")).expect("vad");
        let wake = Wake::new(&models.join("kws"), true).expect("the wake model");
        room.core = Core::new(vad, Some(wake), Language::En);
        room.core.alone(true);
        room
    }

    /// Feeds `sound` a block at a time, the clock keeping pace.
    pub fn hear(&mut self, sound: &[f32]) -> Vec<Effect> {
        let mut effects = Vec::new();
        for block in sound.chunks(FRAME) {
            self.now += Duration::from_millis(32);
            effects.extend(self.core.sound(block, self.now).expect("sound"));
        }
        effects
    }

    /// A whole utterance, with the silence that ends it.
    pub fn utter(&mut self, speech: &[f32]) -> Vec<Effect> {
        let mut effects = self.hear(&quiet(500));
        effects.extend(self.hear(speech));
        effects.extend(self.hear(&quiet(800)));
        effects
    }

    /// An utterance the recognizer writes down as `text`: everything it led to.
    pub fn say(&mut self, text: &str) -> Vec<Event> {
        let effects = self.utter(sentence());
        self.write(effects, text)
    }

    /// Answers the jobs among `effects` with `text`.
    pub fn write(&mut self, effects: Vec<Effect>, text: &str) -> Vec<Event> {
        let turn = jobs(&effects).last().map(|j| j.turn);
        let mut events = told(effects);
        if let Some(turn) = turn {
            events.extend(told(self.core.transcribed(
                turn,
                text.to_string(),
                self.now,
            )));
        }
        events
    }
}

pub fn jobs(effects: &[Effect]) -> Vec<&Job> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Transcribe(job) => Some(job),
            _ => None,
        })
        .collect()
}

pub fn told(effects: Vec<Effect>) -> Vec<Event> {
    effects
        .into_iter()
        .filter_map(|e| match e {
            Effect::Tell(event) => Some(event),
            _ => None,
        })
        .collect()
}

pub fn requests(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Said(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}
