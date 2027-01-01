//! Autopilot: one loop that watches the desktop, decides one step, and runs it
//! as far as the mode allows. No Tauri here, so all of it is tested without a
//! window.

use serde::{Deserialize, Serialize};

pub mod apps;
pub mod ask;
pub mod brain;
pub mod frame_delta;
pub mod guard;
pub mod macro_exec;
pub mod memory;
pub mod pilot;
pub mod preempt;
pub mod safety_gate;
pub mod screen_stream;
pub mod seat;
pub mod terminals;
pub mod vision_schedule;

pub use frame_delta::{
    compute_frame_delta, ActionOutcome, ActionTarget, ActionVerification, ActionVerifier,
    ActionVerifierConfig, FrameDelta, FrameDeltaConfig, FrameDeltaDetector, NormRect, TileGrid,
};
pub use hanzo_computer::{Act, Element, Native, Rect, Role, Tree, Window};
pub use macro_exec::{
    DestructiveActionGate, FrameView, MacroDriver, MacroExecConfig, MacroRunReport, MacroStep,
    MacroStepKind, MacroStepReport, SkydiveMacroExecutor, SpeculativeMacro, REVIEW_CONFIRMATION_MS,
};
pub use preempt::{
    AgentActionLease, InputDisposition, PreemptConfig, PreemptReason, PreemptState, PreemptYield,
    PreemptionGuard,
};
pub use safety_gate::{
    GateOutcome, KaiNoulDecision, KaiNoulVerdict, PendingAction, SafetyGate, SafetyGateConfig,
};
pub use screen_stream::{
    compute_dhash, compute_frame_diff, compute_l1_delta, FrameBurst, FrameDiffMetrics, PixelFormat,
    ScreenFrame, ScreenStreamConfig, ScreenStreamError, ScreenStreamRingBuffer, StreamDecision,
    StreamStats, MAX_BURST_FRAMES,
};
pub use vision_schedule::{
    AdaptiveFrameScheduler, CaptureTier, ScheduleDecision, ScheduleReason, SchedulerConfig,
    SchedulerSignals, SchedulerTelemetry, BURST_INTERVAL_US, IDLE_INTERVAL_US,
    INTERACTIVE_INTERVAL_US, WATCH_INTERVAL_US,
};

/// How far it may go. Manual is the default and proposes only. Cowork runs a
/// step the person allowed and yields when they touch the keyboard. Autopilot
/// runs what `guard` calls safe and holds the rest for the person.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Manual,
    Cowork,
    Autopilot,
}

/// Who a request comes from, set from how it arrived. It is never read from a
/// request: it cannot be deserialized.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "caller", rename_all = "snake_case")]
pub enum Caller {
    /// At this computer: the process holding the seat, calling in process.
    #[default]
    Person,
    /// Another program. `name` is the id its connection has on the router,
    /// which it chose: it is shown, and nothing is allowed on the strength of it.
    Agent { name: String },
    /// The person, from a device paired with this computer.
    Remote { person: String, device: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Output is moving, or a foreground job runs.
    Working,
    /// Stopped at a question only a person or Autopilot can answer.
    Asking,
    /// Stopped at a usage limit that lifts by itself.
    Waiting,
    /// Its last job ended in an error.
    Failed,
    /// At a prompt with nothing running.
    Idle,
}

/// An agent's usage limit, as its screen tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    /// Unix seconds it lifts, where the screen says.
    pub until: Option<u64>,
}

impl std::fmt::Display for Limit {
    /// `waiting until 12:09 AM`, in this computer's time zone.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let at = self
            .until
            .and_then(|u| chrono::DateTime::from_timestamp(i64::try_from(u).ok()?, 0));
        match at {
            Some(at) => {
                let at = at.with_timezone(&chrono::Local).format("%-I:%M %p");
                write!(f, "waiting until {at}")
            }
            None => f.write_str("waiting for its limit to reset"),
        }
    }
}

/// One terminal tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terminal {
    /// The accessibility element it is read from and typed into.
    pub element: u64,
    /// Its pty, when exactly one fits. `None` means Autopilot never types here.
    pub tty: Option<String>,
    pub cwd: Option<String>,
    /// The program in the foreground: `claude`, `codex`, `agy`, `zsh`, `go test`.
    pub program: String,
    /// The program is a coding agent.
    pub agent: bool,
    pub state: State,
    /// Unix seconds since it entered `state`.
    pub since: u64,
    /// The question it is stopped at, when `Asking`. `None` while `Asking` means
    /// it cannot be read whole, so it is the person's to answer.
    pub question: Option<String>,
    /// The usage limit its agent is stopped at.
    #[serde(default)]
    pub limit: Option<Limit>,
    /// Its last lines, secrets redacted.
    pub tail: String,
    /// This process runs inside it: never typed into.
    pub own: bool,
}

/// Where a line of the list is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A tab of a terminal window.
    Window,
    Tmux,
    Screen,
    /// An agent with no terminal of its own.
    Process,
}

/// Who started what a line runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum Origin {
    /// A run of Hanzo Science; `run` is its id where it can be told.
    Science { run: Option<String> },
    /// An agent, or the daemon dispatching one.
    Agent,
    /// A person, by hand.
    Person,
}

/// One terminal, agent or running job of a computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// What it is managed by; it stays the same while the thing lives.
    pub id: String,
    pub kind: Kind,
    pub program: String,
    pub agent: bool,
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub state: State,
    /// Unix seconds since it entered `state`.
    pub since: u64,
    /// Unix seconds it started, where the process is known.
    pub started: Option<u64>,
    /// The terminal program, the multiplexer's session, or the parent.
    pub by: String,
    pub question: Option<String>,
    #[serde(default)]
    pub limit: Option<Limit>,
    pub tail: String,
    /// This process runs inside it: never typed into or stopped.
    pub own: bool,
    /// Text can be sent to it.
    pub send: bool,
    /// Who started it; none for a shell at its prompt.
    pub origin: Option<Origin>,
}

/// One computer's terminals, agents and goals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    /// The cloud's id, to tell namesakes apart; empty for this one.
    #[serde(default)]
    pub id: String,
    pub computer: String,
    /// The computer this seat is on.
    pub here: bool,
    pub reachable: bool,
    /// Unix seconds it was last heard; 0 for never.
    pub seen: u64,
    pub terminals: Vec<Line>,
    pub goals: Vec<serde_json::Value>,
}

/// Unix seconds now.
pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// An agent another watcher on this computer says is running.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reported {
    pub program: String,
    pub folder: String,
    pub task: String,
    /// Unix milliseconds it started.
    pub since: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Changes nothing.
    Read,
    /// Can be undone here, on this machine.
    Undo,
    /// Cannot: deletes, sends, publishes, deploys, pays, grants, or unknown.
    Final,
}

/// Who chose the step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum Source {
    Rule,
    Habit,
    Model { name: String, local: bool, ms: u64 },
}

/// One thing to do, with everything the person needs to judge it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub id: u64,
    pub acts: Vec<Act>,
    /// The window or terminal it works on, in words.
    pub target: String,
    pub terminal: Option<u64>,
    /// One sentence.
    pub why: String,
    pub risk: Risk,
    pub source: Source,
}

/// Something Hanzo says unasked while the person works.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hint {
    /// Answered as a step is: a yes makes `request` the person's.
    pub id: u64,
    /// One sentence.
    pub text: String,
    /// What Hanzo would then do, in the words the person would ask it with;
    /// empty when it is theirs to do.
    pub request: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    Run,
    /// Held for the person.
    Hold {
        reason: String,
    },
    Refuse {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Mode {
        mode: Mode,
    },
    Terminals {
        terminals: Vec<Terminal>,
    },
    /// Every computer's list, when one of them changed.
    Computers {
        computers: Vec<Computer>,
    },
    /// Nothing to say: whoever listens is still heard.
    Alive,
    /// This computer's list, when it changed.
    Lines {
        lines: Vec<Line>,
    },
    Proposed {
        step: Step,
        verdict: Verdict,
        /// The goal it serves; none for standing work.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<u64>,
    },
    Ran {
        step: u64,
        ok: bool,
        detail: String,
        ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<u64>,
    },
    Paused {
        reason: String,
    },
    Reply {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<u64>,
    },
    /// Said unasked; none when it no longer stands.
    Hint {
        hint: Option<Hint>,
    },
    /// An answer being written: all of it so far. The `Reply` follows.
    Answering {
        text: String,
    },
    /// A goal as it now stands (`brain::Goal::view`).
    Goal {
        goal: serde_json::Value,
    },
}
