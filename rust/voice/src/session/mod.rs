//! Voice as a whole. `Core` decides what each block of sound, each key press
//! and each transcript mean; `Voice` owns the devices and the models and
//! carries `Core`'s wishes out. Tests drive `Core` with recorded sound.

mod core;
mod runner;

use std::{
    path::PathBuf,
    sync::{
        mpsc::{channel, Receiver, Sender},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::Duration,
};

use anyhow::Result;

use crate::{
    denoise::DenoiseMode,
    hear::{Ear, EarConfig, EarKind},
    mic::Refusal,
    say::{Manner, Mouth, MouthConfig, MouthKind},
    vad::Vad,
    wake::Wake,
    words::{Answer, Correction},
    Language,
};

pub use self::core::{named, Core, PHRASE};
use self::runner::{Command, Message, Running};

/// The choices for `Settings.stay`.
pub const STAYS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// The most terms `Voice::terms` keeps.
pub const TERMS: usize = 60;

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
    /// Text-to-speech engine (`MouthKind::Auto` chooses Kokoro/LuxTTS Apache-2.0 defaults).
    pub mouth: MouthKind,
    /// Real-time spectral fan-noise suppressor sensitivity (`Balanced` default).
    pub denoise: DenoiseMode,
    /// Optional 3+ second reference WAV file for zero-shot voice cloning (`LuxTts`).
    pub voice_prompt: Option<PathBuf>,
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
            denoise: DenoiseMode::Balanced,
            voice_prompt: None,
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
            voice_prompt: settings.voice_prompt.clone(),
        })?;
        let vad = Vad::new(&settings.models.join("vad/silero_vad.onnx"))?;
        let wake = settings
            .wake
            .then(|| Wake::new(&settings.models.join("kws"), settings.alone))
            .transpose()?;
        let mut core = Core::new(vad, wake, settings.language);
        core.denoise(settings.denoise);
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

    /// Dynamically switches real-time spectral fan-noise suppression sensitivity.
    pub fn denoise(&self, mode: DenoiseMode) {
        self.send(Command::Denoise(mode));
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

pub(super) fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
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

#[cfg(test)]
mod tests {
    use crate::{say::Speech, RATE};

    use super::core::{hints, joined, opens_with_name, unphrased};
    use super::runner::{make, Made};
    use super::*;

    #[test]
    fn the_wake_phrase_is_not_part_of_the_request() {
        // Primary Autopilot wake phrases
        assert_eq!(unphrased("Hey Autopilot, open Zed."), "open Zed.");
        assert_eq!(unphrased("Hey, Autopilot, open Zed."), "open Zed.");
        assert_eq!(unphrased("Autopilot, open Zed."), "open Zed.");
        assert_eq!(unphrased("Hey auto pilot, open Zed."), "open Zed.");
        assert_eq!(unphrased("Auto pilot, open Zed."), "open Zed.");
        assert_eq!(unphrased("Auto-pilot, open Zed."), "open Zed.");
        assert_eq!(unphrased("Hey, Otto pilot, open Zed."), "open Zed.");
        assert_eq!(unphrased("Hey Autopilot."), "");
        assert_eq!(unphrased("Autopilot."), "");
        assert_eq!(unphrased("Auto-pilot"), "");
        assert_eq!(unphrased("Hey auto pilot."), "");

        // Legacy Hanzo wake phrases (backwards compatibility)
        assert_eq!(unphrased("Hey Hanzo, open Zed."), "open Zed.");
        assert_eq!(unphrased("Hey, Hanso open Zed"), "open Zed");
        assert_eq!(unphrased("Hanzo, open Zed."), "open Zed.");
        assert_eq!(unphrased("Han zo, open Zed."), "open Zed.");
        assert_eq!(unphrased("Hey Hanzo."), "");

        // Unrelated sentences remain untouched
        assert_eq!(unphrased("open my files"), "open my files");
        assert_eq!(unphrased("handle this file"), "handle this file");
        assert_eq!(
            unphrased("I told Autopilot about it"),
            "I told Autopilot about it"
        );
    }

    #[test]
    fn the_name_alone_counts_only_where_it_opens() {
        for said in [
            "Autopilot, open Zed.",
            "Auto pilot, open Zed.",
            "Auto-pilot, open Zed.",
            "Hey Autopilot.",
            "Hey, Otto pilot, stop",
            "Um, ottopilot open Zed",
            "Hanzo, open Zed.",
            "Um, Hanso open Zed",
            "Hey Hanzo.",
            "Han zo, stop",
            "汉佐打开",
        ] {
            assert!(named(said), "named({said})");
            assert!(opens_with_name(said), "opens_with_name({said})");
        }
        for said in [
            "I told Autopilot about it",
            "the Autopilot app",
            "pilot the plane",
            "I told Hanzo about it",
            "the Hanzo app",
            "open my files",
        ] {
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
            [
                "Kowalski",
                "Zed",
                "Hey Autopilot",
                "Autopilot",
                "Hey Hanzo",
                "Hanzo"
            ]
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
    fn settings_default_uses_auto_engines_and_keeps_wake_off() {
        let settings = Settings::default();
        assert_eq!(settings.language, Language::En);
        assert!(!settings.wake);
        assert!(!settings.alone);
        assert_eq!(settings.ear, EarKind::Auto);
        assert_eq!(settings.mouth, MouthKind::Auto);
        assert_eq!(settings.denoise, DenoiseMode::Balanced);
        assert!(settings.voice_prompt.is_none());
        assert!(settings.asr_url.is_none());
        assert!(settings.tts_url.is_none());
    }
}
