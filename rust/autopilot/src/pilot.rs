//! One thread that owns the desktop: it watches the terminals, takes requests,
//! asks `guard` about every step and runs what may run. `Pilot` is the handle
//! the app holds.

mod act;
#[cfg(test)]
mod parity;
mod run;
mod stand;
#[cfg(test)]
mod tests;
mod view;

use crate::apps::App;
use crate::ask::Ask;
use crate::brain::{self, Brain, Said};
use crate::guard::Grant;
use crate::memory::{Record, Store};
use crate::terminals::Watch;
use crate::{Caller, Event, Mode, Native, Step, Terminal};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Where terminals are read from.
pub trait Scan {
    fn scan(&mut self, native: &mut dyn Native) -> Result<Vec<Terminal>>;
}

impl Scan for Watch {
    fn scan(&mut self, native: &mut dyn Native) -> Result<Vec<Terminal>> {
        Watch::scan(self, native)
    }
}

/// What the pilot owns, built on its own thread.
pub struct Parts {
    pub native: Box<dyn Native>,
    pub watch: Box<dyn Scan>,
    pub store: Store,
    pub brain: Brain,
    /// What `open` may be given; `apps::installed()`.
    pub apps: Vec<App>,
}

/// How long it waits.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// Between looks at the terminals.
    pub tick: Duration,
    /// How long the person must be quiet before Autopilot goes on.
    pub quiet: Duration,
    /// How long a screen has to change after an act.
    pub settle: Duration,
    /// How long an application has to open.
    pub open: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Pace {
            tick: Duration::from_secs(1),
            quiet: Duration::from_secs(5),
            settle: Duration::from_secs(2),
            open: Duration::from_secs(10),
        }
    }
}

/// A step held for the person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub step: Step,
    /// The application it works in.
    pub app: String,
    pub reason: String,
    /// What "always" would allow; nothing when it cannot be allowed for good.
    pub grant: Option<Grant>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub mode: Mode,
    /// Screen text may be sent to the cloud.
    pub cloud: bool,
    pub terminals: Vec<Terminal>,
    pub pending: Vec<Pending>,
    /// What the person has allowed for good.
    pub grants: Vec<Grant>,
    /// Why nothing is happening, when something should be.
    pub paused: Option<String>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<Snapshot>,
    subscribers: Mutex<Vec<Sender<Event>>>,
    /// Held while an act is checked and sent, so `stop` and `set_mode` fall
    /// between acts.
    gate: Mutex<()>,
    /// Advanced by `stop`; work begun before is dropped.
    epoch: AtomicU64,
    /// Advanced by each new request of the person; the one under way ends.
    turn: AtomicU64,
    /// The seat is being let go: the act in hand is the last.
    leaving: AtomicBool,
    /// The system's question is on the screen: nothing is sent while it is,
    /// so the engine cannot answer it.
    asking: AtomicBool,
}

/// A thread that panicked left plain data behind, so the lock is still good.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn publish(&self, event: &Event) {
        lock(&self.subscribers).retain(|s| s.send(event.clone()).is_ok());
    }
}

enum Command {
    Ask {
        by: Caller,
        text: String,
        at: Instant,
        epoch: u64,
        turn: u64,
    },
    Answer {
        step: u64,
        allow: bool,
        always: bool,
        at: Instant,
        epoch: u64,
    },
    /// The question ran out of time.
    Silence {
        step: u64,
        epoch: u64,
    },
    History {
        limit: usize,
        reply: Sender<Result<Vec<Record>>>,
    },
    Cloud(bool),
    Forget(Grant),
    Mode(Mode),
    Stopped,
    Quit,
}

pub struct Pilot {
    commands: Sender<Command>,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Pilot {
    /// Starts in the mode last chosen, Manual at first. `build` runs on the
    /// pilot's thread.
    pub fn start(build: impl FnOnce() -> Result<Parts> + Send + 'static) -> Result<Pilot> {
        Pilot::paced(build, Pace::default())
    }

    /// A pilot that puts what it holds before the person through `ask`.
    pub(crate) fn seated(
        build: impl FnOnce() -> Result<Parts> + Send + 'static,
        ask: Arc<dyn Ask>,
    ) -> Result<Pilot> {
        Pilot::begin(build, Some(ask), Pace::default())
    }

    pub fn paced(
        build: impl FnOnce() -> Result<Parts> + Send + 'static,
        pace: Pace,
    ) -> Result<Pilot> {
        Pilot::begin(build, None, pace)
    }

    fn begin(
        build: impl FnOnce() -> Result<Parts> + Send + 'static,
        ask: Option<Arc<dyn Ask>>,
        pace: Pace,
    ) -> Result<Pilot> {
        let shared = Arc::new(Shared::default());
        let (commands, inbox) = channel();
        let (ready, built) = channel();
        let theirs = shared.clone();
        let back = commands.clone();
        let thread =
            std::thread::Builder::new()
                .name("autopilot".into())
                .spawn(move || match build() {
                    Ok(parts) => {
                        lock(&theirs.state).cloud = parts.brain.cloud();
                        let core = run::Core::new(parts, theirs, pace, ask, back);
                        let _ = ready.send(Ok(()));
                        serve(core, &inbox);
                    }
                    Err(e) => {
                        let _ = ready.send(Err(e));
                    }
                })?;
        built
            .recv()
            .map_err(|_| anyhow!("Autopilot stopped while starting"))??;
        Ok(Pilot {
            commands,
            shared,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub fn mode(&self) -> Mode {
        lock(&self.shared.state).mode
    }

    /// Takes effect before the next act.
    pub fn set_mode(&self, mode: Mode) {
        {
            let _gate = lock(&self.shared.gate);
            lock(&self.shared.state).mode = mode;
        }
        self.shared.publish(&Event::Mode { mode });
        self.send(Command::Mode(mode));
    }

    /// Turns the use of cloud models on or off. `brain::CLOUD_NOTICE` says what
    /// the person is turning on.
    pub fn set_cloud(&self, on: bool) {
        lock(&self.shared.state).cloud = on;
        self.send(Command::Cloud(on));
    }

    pub fn ask(&self, text: impl Into<String>) {
        self.ask_by(Caller::Person, text);
    }

    /// A request on behalf of `by`, which is held to what `by` may do.
    pub fn ask_by(&self, by: Caller, text: impl Into<String>) {
        let text = text.into();
        if by == Caller::Person {
            match brain::heard(&text) {
                // Said while work is under way, so it cannot wait its turn.
                Said::Stop => return self.stop(),
                Said::Request | Said::Instead(_) => {
                    self.shared.turn.fetch_add(1, Ordering::SeqCst);
                }
                _ => {}
            }
        }
        let turn = self.shared.turn.load(Ordering::SeqCst);
        let epoch = self.shared.epoch.load(Ordering::SeqCst);
        self.send(Command::Ask {
            by,
            text,
            at: Instant::now(),
            epoch,
            turn,
        });
    }

    /// The person's word on a held step.
    pub fn answer(&self, step: u64, allow: bool, always: bool) {
        let epoch = self.shared.epoch.load(Ordering::SeqCst);
        self.send(Command::Answer {
            step,
            allow,
            always,
            at: Instant::now(),
            epoch,
        });
    }

    /// Takes back something allowed for good.
    pub fn forget(&self, grant: Grant) {
        lock(&self.shared.state).grants.retain(|g| *g != grant);
        self.send(Command::Forget(grant));
    }

    /// Once this returns no further event is sent to the desktop. The mode is
    /// the one it was.
    pub fn stop(&self) {
        self.shared.epoch.fetch_add(1, Ordering::SeqCst);
        {
            let _gate = lock(&self.shared.gate);
            let mut state = lock(&self.shared.state);
            state.pending.clear();
            state.paused = None;
        }
        self.shared.publish(&Event::Paused {
            reason: "stopped".into(),
        });
        self.send(Command::Stopped);
    }

    /// What happened, newest first.
    pub fn history(&self, limit: usize) -> Result<Vec<Record>> {
        let (reply, records) = channel();
        self.send(Command::History { limit, reply });
        records
            .recv()
            .map_err(|_| anyhow!("Autopilot is not running"))?
    }

    /// Ends the pilot after the act in hand. Steps still held are refused and
    /// the chosen mode stays for whoever takes over.
    pub fn leave(&self) {
        self.shared.leaving.store(true, Ordering::SeqCst);
        self.send(Command::Quit);
        if let Some(thread) = lock(&self.thread).take() {
            // A panic there has been reported by the failed sends.
            let _ = thread.join();
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        lock(&self.shared.state).clone()
    }

    /// The system's own question is on the screen.
    pub(crate) fn asking(&self) -> bool {
        self.shared.asking.load(Ordering::SeqCst)
    }

    pub fn subscribe(&self) -> Receiver<Event> {
        let (sender, receiver) = channel();
        lock(&self.shared.subscribers).push(sender);
        receiver
    }

    /// The thread lives as long as the handle; a send fails only if it died.
    fn send(&self, command: Command) {
        if self.commands.send(command).is_err() {
            self.shared.publish(&Event::Paused {
                reason: "Autopilot is not running; restart the app".into(),
            });
        }
    }
}

impl Drop for Pilot {
    fn drop(&mut self) {
        if lock(&self.thread).is_some() {
            self.leave();
        }
    }
}

fn serve(mut core: run::Core, inbox: &Receiver<Command>) {
    let mut next = Instant::now();
    let mut acted = false;
    loop {
        match inbox.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => return core.quit(),
            Ok(Command::Silence { step, epoch }) => core.silence(step, epoch),
            Ok(Command::History { limit, reply }) => {
                // The caller may have stopped waiting.
                let _ = reply.send(core.parts.store.recent(limit));
            }
            Ok(Command::Ask {
                by,
                text,
                at,
                epoch,
                turn,
            }) => {
                core.ask(by, &text, at, epoch, turn);
                acted = true;
            }
            Ok(Command::Answer {
                step,
                allow,
                always,
                at,
                epoch,
            }) => {
                core.answer(step, allow, always, at, epoch);
                acted = true;
            }
            Ok(Command::Cloud(on)) => core.cloud(on),
            Ok(Command::Forget(grant)) => core.forget(&grant),
            Ok(Command::Mode(mode)) => core.moded(mode),
            Ok(Command::Stopped) => core.stopped(),
            Err(RecvTimeoutError::Timeout) => {}
        }
        // A look at the terminals that fell due while a request ran waits its
        // turn again: nothing is read behind a confirmation.
        if std::mem::take(&mut acted) {
            next = Instant::now() + core.pace.tick;
        }
        if Instant::now() >= next {
            core.tick();
            next = Instant::now() + core.pace.tick;
        }
    }
}
