//! Hears and speaks on the person's machine. Text goes in to be spoken, text
//! comes out as heard. Nothing is captured while voice is off, no audio is
//! written anywhere, and nothing here opens a connection.

pub mod barge_in;
pub mod clone_vault;
pub mod denoise;
pub mod echo;
pub mod hear;
pub mod mel;
pub mod mic;
pub mod repair;
pub mod say;
pub mod session;
pub mod sound;
pub mod speaker;
pub mod system;
pub mod turn;
pub mod vad;
pub mod wake;
pub mod words;

#[cfg(test)]
mod bench_tests;

pub use barge_in::{
    AcousticTick, BargeInConfig, BargeInController, BargeInDecision, InterruptReason,
    SemanticClass, DEFAULT_DUCK_GAIN_DB,
};
pub use clone_vault::{
    speaker_similarity, EnrollOptions, PreparedReference, SpeakerFingerprint, VoiceCloneProfile,
    VoiceCloneVault,
};
pub use denoise::{DenoiseConfig, DenoiseMode, SpectralDenoiser};
pub use echo::{Echo, NlmsAec, NlmsConfig, NlmsStats};
pub use hear::{EarConfig, EarKind};
pub use repair::{
    damerau_levenshtein_bounded, double_metaphone_simplified, RepairEdit, RepairKind,
    RepairResult, TranscriptRepairer, TranscriptRepairerConfig,
};
pub use say::{LuxTts, LuxTtsConfig, MouthConfig, MouthKind, VoicePrompt};
pub use turn::{
    PacingDecision, PacingReason, ProsodyCues, SemanticTurnPacer, SemanticTurnPacerConfig,
    TurnPace,
};

/// Every model here hears 16 kHz mono.
pub const RATE: u32 = 16_000;

/// The languages a person can pick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    En,
    Zh,
    Fr,
    Ko,
    Pl,
    Es,
}

impl Language {
    pub const ALL: [Language; 6] = [
        Language::En,
        Language::Zh,
        Language::Fr,
        Language::Ko,
        Language::Pl,
        Language::Es,
    ];

    /// Whether voice hears it well enough to be offered. Mandarin and Korean are
    /// not: their recognizer runs (`hear::Whisper`), but measured 10% of
    /// Mandarin and 54% of Korean words wrong on clean sound, 1.2 to 1.5 s
    /// late at the median against 0.4 s for English.
    pub fn available(self) -> bool {
        !matches!(self, Language::Zh | Language::Ko)
    }

    pub fn name(self) -> &'static str {
        match self {
            Language::En => "English",
            Language::Zh => "Chinese",
            Language::Fr => "French",
            Language::Ko => "Korean",
            Language::Pl => "Polish",
            Language::Es => "Spanish",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Language::En => "en",
            Language::Zh => "zh",
            Language::Fr => "fr",
            Language::Ko => "ko",
            Language::Pl => "pl",
            Language::Es => "es",
        }
    }
}

/// One thread for the models that run while voice waits. Spread over every core
/// they spend more waking threads than computing.
pub(crate) fn one() -> Option<rten::RunOptions> {
    static ONE: Pool = Pool::new();
    single(&ONE)
}

/// Another one thread, for reading words still being said: it takes neither the
/// cores a finished request is read on nor the thread the waiting models use.
pub(crate) fn aside() -> Option<rten::RunOptions> {
    static ASIDE: Pool = Pool::new();
    single(&ASIDE)
}

type Pool = std::sync::OnceLock<std::sync::Arc<rten::ThreadPool>>;

fn single(pool: &Pool) -> Option<rten::RunOptions> {
    let pool = pool.get_or_init(|| std::sync::Arc::new(rten::ThreadPool::with_num_threads(1)));
    Some(rten::RunOptions::default().with_thread_pool(Some(pool.clone())))
}

/// The ONNX file at `path`, run on the processor.
pub(crate) fn load(path: &std::path::Path) -> anyhow::Result<rten::Model> {
    rten::ModelOptions::with_all_ops()
        .load_file(path)
        .map_err(|e| anyhow::anyhow!("cannot load {}: {e}", path.display()))
}
