//! Hears and speaks on the person's machine. Text goes in to be spoken, text
//! comes out as heard. Nothing is captured while voice is off, no audio is
//! written anywhere, and nothing here opens a connection.

pub mod echo;
pub mod hear;
pub mod mel;
pub mod mic;
pub mod say;
pub mod session;
pub mod speaker;
pub mod turn;
pub mod vad;
pub mod wake;
pub mod words;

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

/// The ONNX file at `path`, run on the processor.
/// One thread for the models that run while voice waits. Spread over every core
/// they spend more waking threads than computing.
pub(crate) fn one() -> Option<rten::RunOptions> {
    static ONE: std::sync::OnceLock<std::sync::Arc<rten::ThreadPool>> = std::sync::OnceLock::new();
    let pool = ONE.get_or_init(|| std::sync::Arc::new(rten::ThreadPool::with_num_threads(1)));
    Some(rten::RunOptions::default().with_thread_pool(Some(pool.clone())))
}

pub(crate) fn load(path: &std::path::Path) -> anyhow::Result<rten::Model> {
    rten::ModelOptions::with_all_ops()
        .load_file(path)
        .map_err(|e| anyhow::anyhow!("cannot load {}: {e}", path.display()))
}
