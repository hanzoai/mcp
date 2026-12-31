//! One thread that owns the desktop: it watches the terminals, takes requests,
//! asks `guard` about every step and runs what may run. `Pilot` is the handle
//! the app holds.

mod act;
mod far;
mod goals;
mod hint;
mod manage;
#[cfg(test)]
mod managing;
#[cfg(test)]
mod parity;
mod rest;
mod run;
mod stand;
#[cfg(test)]
mod tests;
mod view;

use crate::apps::App;
use crate::ask::Ask;
use crate::brain::{self, Brain, Goal, Said};
use crate::guard::Grant;
use crate::memory::{Record, Store};
use crate::terminals::Watch;
use crate::{Act, Caller, Event, Hint, Line, Mode, Native, Reported, Step, Terminal};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub(crate) use far::here;
pub use manage::Request;

/// Where terminals are read from.
pub trait Scan {
    fn scan(&mut self, native: &mut dyn Native) -> Result<Vec<Terminal>>;

    /// Unix seconds now, by the clock limits are timed against.
    fn now(&self) -> u64 {
        crate::now()
    }

    /// Every terminal and agent, given the windows' of the last scan.
    fn lines(&mut self, _: &[Terminal]) -> Vec<Line> {
        Vec::new()
    }
    /// What another watcher on this computer says runs here.
    fn told(&mut self, _: Vec<Reported>) {}
    /// A pane as last seen.
    fn seen(&self, _: &str) -> Option<Terminal> {
        None
    }
    /// The last lines of what has no window.
    fn content(&mut self, id: &str, _: usize) -> Result<String> {
        Err(anyhow!("there is no `{id}`"))
    }
    /// One act sent to a pane.
    fn press(&mut self, id: &str, _: &Act) -> Result<()> {
        Err(anyhow!("there is no `{id}`"))
    }
    /// Ends what a line runs.
    fn finish(&mut self, id: &str, _: &[Terminal]) -> Result<()> {
        Err(anyhow!("`{id}` cannot be stopped here"))
    }
    /// Starts a program in a folder; gives the new line's id.
    fn begin(&mut self, _: &str, _: &str) -> Result<String> {
        Err(anyhow!("nothing can be started here"))
    }
}

impl Scan for Watch {
    fn scan(&mut self, native: &mut dyn Native) -> Result<Vec<Terminal>> {
        Watch::scan(self, native)
    }
    fn lines(&mut self, terminals: &[Terminal]) -> Vec<Line> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.listed(terminals, now)
    }
    fn told(&mut self, agents: Vec<Reported>) {
        Watch::told(self, agents)
    }
    fn seen(&self, id: &str) -> Option<Terminal> {
        Watch::seen(self, id)
    }
    fn content(&mut self, id: &str, lines: usize) -> Result<String> {
        Watch::content(self, id, lines)
    }
    fn press(&mut self, id: &str, act: &Act) -> Result<()> {
        self.pressed(id, act)
    }
    fn finish(&mut self, id: &str, terminals: &[Terminal]) -> Result<()> {
        Watch::finish(self, id, terminals)
    }
    fn begin(&mut self, folder: &str, program: &str) -> Result<String> {
        Watch::begin(self, folder, program)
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
    /// Between looks for something worth saying unasked.
    pub look: Duration,
    /// The quiet kept after something was.
    pub gap: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Pace {
            tick: Duration::from_secs(1),
            quiet: Duration::from_secs(5),
            settle: Duration::from_secs(2),
            open: Duration::from_secs(10),
            look: Duration::from_secs(20),
            gap: Duration::from_secs(180),
        }
    }
}

/// Milliseconds a request took: in all, from its words to its end, and of that
/// reading the screen, choosing what to do and doing it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Took {
    pub total: u64,
    pub looking: u64,
    pub deciding: u64,
    pub acting: u64,
}

/// Requests a median is taken of.
const TIMED: usize = 10;

/// How long requests take: the last one, and the median of the last ten, part
/// by part. One that waited for the person or for something to happen is not
/// counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timing {
    pub last: Took,
    pub median: Took,
}

impl Timing {
    /// Of requests in the order they ended.
    fn of(took: &VecDeque<Took>) -> Option<Timing> {
        let median = |part: fn(&Took) -> u64| {
            let mut all: Vec<u64> = took.iter().map(part).collect();
            all.sort_unstable();
            let half = all.len() / 2;
            match all.len() % 2 {
                0 => (all[half - 1] + all[half]) / 2,
                _ => all[half],
            }
        };
        Some(Timing {
            last: *took.back()?,
            median: Took {
                total: median(|t| t.total),
                looking: median(|t| t.looking),
                deciding: median(|t| t.deciding),
                acting: median(|t| t.acting),
            },
        })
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
    /// Every terminal and agent of this computer.
    #[serde(default)]
    pub lines: Vec<Line>,
    pub pending: Vec<Pending>,
    /// What the person has allowed for good.
    pub grants: Vec<Grant>,
    /// Why nothing is happening, when something should be.
    pub paused: Option<String>,
    /// What Hanzo has said unasked, while it may be answered.
    #[serde(default)]
    pub hint: Option<Hint>,
    /// How long requests take.
    #[serde(default)]
    pub timing: Option<Timing>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<Snapshot>,
    /// Other computers as last heard, and whether they are being watched.
    others: Mutex<BTreeMap<String, crate::Computer>>,
    watching: std::sync::OnceLock<()>,
    subscribers: Mutex<Vec<Sender<Event>>>,
    /// Held while an act is checked and sent, so `stop` and `set_mode` fall
    /// between acts.
    gate: Mutex<()>,
    /// Advanced by `stop`; work begun before is dropped.
    epoch: AtomicU64,
    /// Advanced by each new request of the person; the quick one under way
    /// ends.
    turn: AtomicU64,
    /// The seat is being let go: the act in hand is the last.
    leaving: AtomicBool,
    /// The system's question is on the screen: nothing is sent while it is,
    /// so the engine cannot answer it.
    asking: AtomicBool,
    /// The last goal id given out.
    goals: AtomicU64,
    /// Goals stopped one at a time: nothing more is sent for them.
    halted: Mutex<HashSet<u64>>,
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
    /// The words of a request so far.
    Early {
        text: String,
        at: Instant,
    },
    Ask {
        goal: u64,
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
    /// Reads the memory on the thread that owns it.
    Read(Box<dyn FnOnce(&Store) + Send>),
    /// The person's words for a held goal.
    Reply {
        goal: u64,
        by: Caller,
        text: String,
        at: Instant,
        epoch: u64,
    },
    Halt(u64),
    Manage {
        by: Caller,
        request: Request,
        reply: Sender<Result<serde_json::Value>>,
    },
    Told(Vec<Reported>),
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

    /// The words of the person's request so far, as they are heard or typed:
    /// pass them at each pause, as they would be given to `ask`. What they will
    /// need is made ready, and nothing is done until `ask` has the final words.
    pub fn early(&self, words: impl Into<String>) {
        self.send(Command::Early {
            text: words.into(),
            at: Instant::now(),
        });
    }

    pub fn ask(&self, text: impl Into<String>) -> u64 {
        self.ask_by(Caller::Person, text)
    }

    /// A request on behalf of `by`, which is held to what `by` may do.
    /// Returns the goal's id; 0 when the word was to stop. Words that answer
    /// a question add no goal.
    pub fn ask_by(&self, by: Caller, text: impl Into<String>) -> u64 {
        let text = text.into();
        if by == Caller::Person {
            match brain::heard(&text) {
                // Said while work is under way, so it cannot wait its turn.
                Said::Stop => {
                    self.stop();
                    return 0;
                }
                Said::Request | Said::Instead(_) => {
                    self.shared.turn.fetch_add(1, Ordering::SeqCst);
                }
                _ => {}
            }
        }
        let turn = self.shared.turn.load(Ordering::SeqCst);
        let epoch = self.shared.epoch.load(Ordering::SeqCst);
        let goal = self.shared.goals.fetch_add(1, Ordering::SeqCst) + 1;
        self.send(Command::Ask {
            goal,
            by,
            text,
            at: Instant::now(),
            epoch,
            turn,
        });
        goal
    }

    /// Words for a held goal; none means try again.
    pub fn reply(&self, goal: u64, text: impl Into<String>) {
        self.reply_by(Caller::Person, goal, text);
    }

    pub fn reply_by(&self, by: Caller, goal: u64, text: impl Into<String>) {
        let epoch = self.shared.epoch.load(Ordering::SeqCst);
        self.send(Command::Reply {
            goal,
            by,
            text: text.into(),
            at: Instant::now(),
            epoch,
        });
    }

    /// Stops one goal. No further event is sent for it.
    pub fn halt(&self, goal: u64) {
        {
            let _gate = lock(&self.shared.gate);
            lock(&self.shared.halted).insert(goal);
        }
        self.send(Command::Halt(goal));
    }

    /// Does what `request` asks of one line of the list, for `by`, who is held
    /// to what `by` may do. Waits for the act.
    pub fn manage(&self, by: Caller, request: Request) -> Result<serde_json::Value> {
        let (reply, done) = channel();
        self.send(Command::Manage { by, request, reply });
        done.recv()
            .map_err(|_| anyhow!("Autopilot is not running"))?
    }

    /// What another watcher on this computer says runs here.
    pub fn told(&self, agents: Vec<Reported>) {
        self.send(Command::Told(agents));
    }

    /// The last `limit` goals, newest first.
    pub fn goals(&self, limit: usize) -> Result<Vec<Goal>> {
        self.read(move |store| store.goals(limit))
    }

    /// One goal and what was done for it, newest first.
    pub fn goal(&self, id: u64, limit: usize) -> Result<Option<(Goal, Vec<Record>)>> {
        self.read(move |store| match store.goal(id)? {
            Some(goal) => Ok(Some((goal, store.steps(id, limit)?))),
            None => Ok(None),
        })
    }

    fn read<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (reply, found) = channel();
        self.send(Command::Read(Box::new(move |store| {
            // The caller may have stopped waiting.
            let _ = reply.send(read(store));
        })));
        found
            .recv()
            .map_err(|_| anyhow!("Autopilot is not running"))?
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
        self.read(move |store| store.recent(limit))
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
        // With a goal to carry on, only what is already waiting is read;
        // otherwise it sleeps until the next look or the next wake.
        // `try_recv` does not give up the processor, as a wait of nothing does.
        let got = if core.busy() {
            inbox.try_recv().map_err(|e| match e {
                TryRecvError::Empty => RecvTimeoutError::Timeout,
                TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
            })
        } else {
            let wake = core.lifts(core.due(next));
            inbox.recv_timeout(wake.saturating_duration_since(Instant::now()))
        };
        match got {
            Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => return core.quit(),
            Ok(Command::Silence { step, epoch }) => core.silence(step, epoch),
            Ok(Command::Early { text, at }) => core.early(&text, at),
            Ok(Command::Read(read)) => read(&core.parts.store),
            Ok(Command::Ask {
                goal,
                by,
                text,
                at,
                epoch,
                turn,
            }) => {
                core.ask(goal, by, &text, at, epoch, turn);
                acted = true;
            }
            Ok(Command::Reply {
                goal,
                by,
                text,
                at,
                epoch,
            }) => core.said(goal, by, &text, at, epoch),
            Ok(Command::Halt(goal)) => core.halt(goal),
            Ok(Command::Manage { by, request, reply }) => {
                // The caller may have stopped waiting.
                let _ = reply.send(core.manage(&by, request));
                acted = true;
            }
            Ok(Command::Told(agents)) => core.parts.watch.told(agents),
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
        core.alarm();
        core.resume_limits();
        core.advance();
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    #[test]
    fn the_last_and_the_middle_of_each_part() {
        assert_eq!(Timing::of(&VecDeque::new()), None);
        let took = |total, looking| Took {
            total,
            looking,
            ..Took::default()
        };
        let all: VecDeque<Took> = [took(9, 1), took(1, 5), took(5, 3)].into();
        let timing = Timing::of(&all).expect("some");
        assert_eq!(timing.last, took(5, 3));
        assert_eq!(timing.median, took(5, 3));
        let two: VecDeque<Took> = [took(10, 2), took(20, 4)].into();
        assert_eq!(Timing::of(&two).expect("some").median, took(15, 3));
    }
}
