//! Every terminal and agent of this computer as one list: the windows' tabs,
//! the panes of `tmux` and `screen`, and the agents that have neither. Each has
//! an id that lasts as long as it does, and each agent is listed once.

use super::mux::{Mux, Pane};
use super::procs::Process;
use super::{clean, link, observe, screen, settle, tail, Track, Watch};
use crate::{Act, Kind, Line, Origin, Reported, State, Terminal};
use anyhow::{anyhow, bail, Context as _, Result};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

/// Lines of a pane read at each scan.
const SEEN: usize = 60;
/// How long after it last used the processor an agent still counts as working.
const BUSY_MS: u64 = 10_000;
/// Processor time, per second of wall clock, that is work and not idling.
const WORK_MS: u64 = 20;
/// What `start` may run besides an agent.
const SHELLS: &[&str] = &["bash", "zsh", "sh", "fish"];

/// Builds, tests and training runs, by program and first argument; an empty
/// list is any argument.
const JOBS: &[(&str, &[&str])] = &[
    (
        "cargo",
        &["build", "test", "check", "run", "bench", "clippy"],
    ),
    ("go", &["build", "test"]),
    ("npm", &["test", "run"]),
    ("pnpm", &["test", "run"]),
    ("docker", &["build"]),
    ("cmake", &["--build"]),
    ("make", &[]),
    ("ninja", &[]),
    ("pytest", &[]),
    (
        "hanzo-engine",
        &[
            "train",
            "distill",
            "merge",
            "quantize",
            "calibrate",
            "bench",
        ],
    ),
    ("hanzo-train", &[]),
    ("hanzo-evo", &[]),
    ("hanzo-packager", &[]),
    ("hanzo-gate", &[]),
    ("gen-bench", &[]),
];
/// Where the daemon runs a Science run, one folder named for each.
const RUNS: &str = "/research/workspaces/";

/// `cargo test`, for a command line that is a job.
fn job(args: &[String]) -> Option<String> {
    let first = base(args.first()?);
    // `cargo +nightly test` names its toolchain first.
    let sub = args.iter().skip(1).find(|a| !a.starts_with('+'));
    let (name, subs) = JOBS.iter().find(|(name, _)| *name == first)?;
    if subs.is_empty() {
        return Some((*name).to_string());
    }
    let sub = sub.filter(|s| subs.contains(&s.as_str()))?;
    Some(format!("{name} {sub}"))
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The run a folder under the daemon's workspaces belongs to.
fn run_of(folder: &str) -> Option<String> {
    let (_, rest) = folder.split_once(RUNS)?;
    rest.split('/')
        .next()
        .filter(|r| !r.is_empty())
        .map(str::to_string)
}

/// An agent with no terminal, or a job, between scans.
pub(super) struct Idle {
    cpu: u64,
    at: u64,
    busy: Option<u64>,
    state: State,
    since: u64,
}

/// A pane between scans.
pub(super) struct Held {
    pane: Pane,
    track: Track,
    seen: Terminal,
}

/// The element number a pane is judged under; no accessibility element has one
/// this high.
fn element(id: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish() | 1 << 63
}

/// The branch checked out in `folder`, or its commit when none is.
fn branch(folder: &str) -> Option<String> {
    let dir = Path::new(folder)
        .ancestors()
        .find(|d| d.join(".git").exists())?;
    let dot = dir.join(".git");
    // A linked worktree's `.git` is a file that names its directory.
    let git = match std::fs::read_to_string(&dot) {
        Ok(text) => dir.join(text.strip_prefix("gitdir:")?.trim()),
        Err(_) => dot,
    };
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    Some(match head.strip_prefix("ref: refs/heads/") {
        Some(name) => name.to_string(),
        None => head.chars().take(12).collect(),
    })
}

/// The pid and start time of a `p-<pid>-<start>` id.
fn process_of(id: &str) -> Option<(u32, u64)> {
    let (pid, start) = id.strip_prefix("p-")?.split_once('-')?;
    Some((pid.parse().ok()?, start.parse().ok()?))
}

/// The element of a `w-<emulator>-<element>` id.
pub(crate) fn window_of(id: &str) -> Option<u64> {
    let (_, element) = id.strip_prefix("w-")?.split_once('-')?;
    u64::from_str_radix(element, 16).ok()
}

/// The processes above `pid`, nearest first.
fn above<'a>(
    pid: u32,
    by_pid: &'a HashMap<u32, &'a Process>,
) -> impl Iterator<Item = &'a Process> + 'a {
    let mut at = by_pid.get(&pid).map_or(0, |p| p.ppid);
    let mut seen = HashSet::new();
    std::iter::from_fn(move || {
        let p = by_pid
            .get(&at)
            .filter(|p| p.pid > 1 && seen.insert(p.pid))?;
        at = p.ppid;
        Some(*p)
    })
}

/// `root` and everything below it.
fn subtree(root: u32, all: &[Process]) -> Vec<u32> {
    let mut out = vec![root];
    let mut at = 0;
    while at < out.len() {
        let parent = out[at];
        out.extend(all.iter().filter(|p| p.ppid == parent).map(|p| p.pid));
        at += 1;
    }
    out
}

fn line(id: String, kind: Kind, t: &Terminal, by: String) -> Line {
    Line {
        id,
        kind,
        program: t.program.clone(),
        agent: t.agent,
        branch: t.cwd.as_deref().and_then(branch),
        folder: t.cwd.clone(),
        state: t.state,
        since: t.since,
        started: None,
        by,
        question: t.question.clone(),
        limit: t.limit,
        tail: t.tail.clone(),
        own: t.own,
        send: !t.own,
        origin: None,
    }
}

impl Watch {
    /// What another watcher on this computer says runs here.
    pub(crate) fn told(&mut self, agents: Vec<Reported>) {
        self.reported = agents;
    }

    /// The Science run `p` is part of: it or one above it works in the run's
    /// folder, or is the runtime the daemon started for one.
    fn science(&mut self, p: &Process, by_pid: &HashMap<u32, &Process>) -> Option<Origin> {
        let chain: Vec<Process> = std::iter::once(p)
            .chain(above(p.pid, by_pid))
            .cloned()
            .collect();
        for one in chain {
            if let Some(run) = self.procs.cwd(one.pid).as_deref().and_then(run_of) {
                return Some(Origin::Science { run: Some(run) });
            }
            // An isolated run has no folder of its own on this computer.
            if self.command(&one).iter().any(|a| a == "hanzo-research") {
                return Some(Origin::Science { run: None });
            }
        }
        None
    }

    fn origin(
        &mut self,
        p: &Process,
        by_pid: &HashMap<u32, &Process>,
        agents: &HashMap<u32, &'static str>,
    ) -> Origin {
        if let Some(science) = self.science(p, by_pid) {
            return science;
        }
        let dispatched =
            above(p.pid, by_pid).any(|a| agents.contains_key(&a.pid) || a.name == "hanzod");
        if dispatched {
            Origin::Agent
        } else {
            Origin::Person
        }
    }

    /// The list, given the windows' terminals of the scan at `now`.
    pub(crate) fn listed(&mut self, terminals: &[Terminal], now: u64) -> Vec<Line> {
        let all = self.procs.all();
        let by_pid: HashMap<u32, &Process> = all.iter().map(|p| (p.pid, p)).collect();
        let me = self.procs.me();
        let mine: HashSet<u32> = above(me, &by_pid).map(|p| p.pid).chain([me]).collect();

        let agents: HashMap<u32, &'static str> = all
            .iter()
            .filter_map(|p| Some((p.pid, screen::running(&self.command(p))?.name)))
            .collect();
        // What runs in a pty's foreground: a command, not the shell waiting.
        let front: HashMap<&str, &Process> = all
            .iter()
            .filter(|p| p.pid == p.pgrp && p.pgrp == p.tpgid)
            .filter_map(|p| Some((p.tty.as_deref()?, p)))
            .collect();

        let mut out = Vec::new();
        for t in terminals {
            let emulator = self.emulators.get(&t.element).copied().unwrap_or(0);
            let by = by_pid.get(&emulator).map(|p| p.name.clone());
            let id = format!("w-{emulator}-{:x}", t.element);
            let mut shown = line(id, Kind::Window, t, by.unwrap_or_default());
            if let Some(p) = t.tty.as_deref().and_then(|tty| front.get(tty)) {
                shown.origin = Some(self.origin(p, &by_pid, &agents));
            }
            out.push(shown);
        }

        // Ptys and interactive agents already shown in windows or panes.
        let mut covered: HashSet<String> = terminals.iter().filter_map(|t| t.tty.clone()).collect();
        let mut covered_agents: HashSet<(String, String)> = terminals
            .iter()
            .filter(|t| t.agent)
            .filter_map(|t| Some((t.tty.clone()?, t.program.clone())))
            .collect();
        let mut live = HashSet::new();
        for pane in self.procs.panes(&all) {
            let Some(root) = by_pid.get(&pane.pid) else {
                continue;
            };
            let id = format!("m-{}-{}", pane.pid, root.start);
            let Some(text) = self.procs.capture(&pane, SEEN) else {
                continue;
            };
            covered.insert(pane.tty.clone());
            live.insert(id.clone());
            let kind = match pane.mux {
                Mux::Tmux { .. } => Kind::Tmux,
                Mux::Screen { .. } => Kind::Screen,
            };
            let label = pane.label.clone();
            let pane_tty = pane.tty.clone();
            let own = mine.contains(&pane.pid);
            let seen = self.pane(&id, pane, root, &all, &text, own, now);
            if seen.agent {
                covered_agents.insert((pane_tty, seen.program.clone()));
            }
            let mut shown = line(id, kind, &seen, label);
            if let Some(p) = seen.tty.as_deref().and_then(|tty| front.get(tty)) {
                shown.origin = Some(self.origin(p, &by_pid, &agents));
            }
            out.push(shown);
        }
        self.panes.retain(|id, _| live.contains(id));

        // A window's terminal whose pty could not be told still shows an
        // agent: one process of that program is the one it shows.
        let mut unplaced: Vec<(u32, String, Option<String>)> = terminals
            .iter()
            .filter(|t| t.tty.is_none() && t.agent)
            .map(|t| {
                let emulator = self.emulators.get(&t.element).copied().unwrap_or(0);
                (emulator, t.program.clone(), t.cwd.clone())
            })
            .collect();

        // Agents, then jobs: a Science run's first process, and builds, tests
        // and training anyone else runs.
        let mut jobs: HashMap<u32, String> = HashMap::new();
        for p in &all {
            if agents.contains_key(&p.pid) {
                continue;
            }
            let run = self.procs.cwd(p.pid).as_deref().and_then(run_of);
            let first = run.is_some()
                && !by_pid.get(&p.ppid).is_some_and(|parent| {
                    self.procs.cwd(parent.pid).as_deref().and_then(run_of) == run
                });
            let args = self.command(p);
            let named = job(&args).or_else(|| {
                first.then(|| {
                    args.first()
                        .map_or(p.name.as_str(), |a| base(a))
                        .to_string()
                })
            });
            if let Some(named) = named {
                jobs.insert(p.pid, named);
            }
        }
        let mut found: Vec<&Process> = all
            .iter()
            .filter(|p| agents.contains_key(&p.pid) || jobs.contains_key(&p.pid))
            // A wrapper and what it runs are one, as are an agent and the
            // agents it starts, or a build and the builds it starts.
            .filter(|p| {
                !above(p.pid, &by_pid).any(|a| {
                    if agents.contains_key(&p.pid) {
                        agents.contains_key(&a.pid)
                    } else {
                        jobs.contains_key(&a.pid)
                    }
                })
            })
            // In the foreground of a listed pty, or the agent already shown on
            // that pty even when pgrp != tpgid, is already listed above.
            .filter(|p| {
                let Some(tty) = p.tty.as_deref().filter(|t| covered.contains(*t)) else {
                    return true;
                };
                if p.pgrp == p.tpgid {
                    return false;
                }
                !agents
                    .get(&p.pid)
                    .is_some_and(|prog| covered_agents.contains(&(tty.to_string(), (*prog).into())))
            })
            .collect();
        found.sort_by_key(|p| p.pid);
        let mut quiet = HashSet::new();
        for p in found {
            let agent = agents.get(&p.pid);
            let program = agent.map_or_else(|| jobs[&p.pid].clone(), |a| a.to_string());
            let folder = self.procs.cwd(p.pid).map(|f| clean(&f));
            let placed = unplaced
                .iter()
                .position(|(emulator, prog, cwd)| {
                    *emulator != 0
                        && *prog == program
                        && (cwd.is_none() || cwd.as_deref() == folder.as_deref())
                        && above(p.pid, &by_pid).any(|a| a.pid == *emulator)
                })
                .or_else(|| {
                    unplaced.iter().position(|(emulator, prog, _)| {
                        *emulator != 0
                            && *prog == program
                            && above(p.pid, &by_pid).any(|a| a.pid == *emulator)
                    })
                })
                .or_else(|| {
                    (p.tty.is_some() && agent.is_some())
                        .then(|| {
                            unplaced
                                .iter()
                                .position(|(_, prog, cwd)| {
                                    *prog == program
                                        && cwd.is_some()
                                        && cwd.as_deref() == folder.as_deref()
                                })
                                .or_else(|| {
                                    unplaced.iter().position(|(emulator, prog, cwd)| {
                                        *emulator == 0 && *prog == program && cwd.is_none()
                                    })
                                })
                        })
                        .flatten()
                });
            if let Some(at) = placed {
                unplaced.swap_remove(at);
                continue;
            }
            quiet.insert(p.pid);
            let below = subtree(p.pid, &all);
            let cpu = below.iter().map(|&pid| self.procs.cpu(pid)).sum();
            let started = self.procs.started(p);
            let (state, since) = self.activity(p.pid, cpu, started, now);
            let command = clean(&self.command(p).join(" "));
            let origin = self.origin(p, &by_pid, &agents);
            out.push(Line {
                id: format!("p-{}-{}", p.pid, p.start),
                kind: Kind::Process,
                program,
                agent: agent.is_some(),
                branch: folder.as_deref().and_then(branch),
                folder,
                state,
                since,
                started: Some(started),
                by: by_pid
                    .get(&p.ppid)
                    .map(|a| a.name.clone())
                    .unwrap_or_default(),
                question: None,
                limit: None,
                tail: command.chars().take(300).collect(),
                own: mine.contains(&p.pid) || below.contains(&me),
                send: false,
                origin: Some(origin),
            });
        }
        self.quiet.retain(|pid, _| quiet.contains(pid));
        self.commands.retain(|pid, _| by_pid.contains_key(pid));
        self.told_in(&mut out);
        out
    }

    /// Adds what the other watcher knows of and the process table did not show.
    fn told_in(&self, out: &mut Vec<Line>) {
        let mut taken = HashSet::new();
        for agent in &self.reported {
            let same = out.iter().enumerate().position(|(at, l)| {
                !taken.contains(&at)
                    && l.program == agent.program
                    && l.folder.as_deref() == Some(agent.folder.as_str())
            });
            match same {
                Some(at) => {
                    taken.insert(at);
                }
                None => {
                    taken.insert(out.len());
                    out.push(Line {
                        id: format!("h-{}", agent.task),
                        kind: Kind::Process,
                        program: agent.program.clone(),
                        agent: true,
                        branch: branch(&agent.folder),
                        folder: Some(agent.folder.clone()),
                        state: State::Working,
                        since: agent.since / 1000,
                        started: Some(agent.since / 1000),
                        by: "hanzod".into(),
                        question: None,
                        limit: None,
                        tail: String::new(),
                        own: false,
                        send: false,
                        origin: Some(Origin::Agent),
                    });
                }
            }
        }
    }

    /// The command line, read once for each process.
    fn command(&mut self, p: &Process) -> Vec<String> {
        // A process replaces its command line when it execs.
        let key = (p.start, p.name.clone());
        match self.commands.get(&p.pid) {
            Some((held, args)) if *held == key => args.clone(),
            _ => {
                let args = self.procs.args(p.pid);
                self.commands.insert(p.pid, (key, args.clone()));
                args
            }
        }
    }

    /// Working while it or what it started uses the processor, else waiting.
    fn activity(&mut self, pid: u32, cpu: u64, started: u64, now: u64) -> (State, u64) {
        let was = self.quiet.entry(pid).or_insert(Idle {
            cpu,
            at: now,
            busy: None,
            state: State::Idle,
            since: started,
        });
        let elapsed = now.saturating_sub(was.at);
        if elapsed > 0 {
            if cpu.saturating_sub(was.cpu) * 1000 >= WORK_MS * elapsed {
                was.busy = Some(now);
            }
            was.cpu = cpu;
            was.at = now;
        }
        let working = was.busy.is_some_and(|b| now.saturating_sub(b) < BUSY_MS);
        let state = if working { State::Working } else { State::Idle };
        if state != was.state {
            was.state = state;
            was.since = now / 1000;
        }
        (was.state, was.since)
    }

    /// One pane as a terminal, with its state carried from the last look.
    #[allow(clippy::too_many_arguments)]
    fn pane(
        &mut self,
        id: &str,
        pane: Pane,
        root: &Process,
        all: &[Process],
        text: &str,
        own: bool,
        now: u64,
    ) -> Terminal {
        let mut job: Vec<&Process> = all
            .iter()
            .filter(|p| p.pgrp == root.tpgid && p.tty == root.tty)
            .collect();
        job.sort_by_key(|p| (p.pid != p.pgrp, p.pid));
        let args: Vec<Vec<String>> = job.iter().map(|p| self.command(p)).collect();
        let agent = args.iter().find_map(|a| screen::running(a));
        let program = match agent {
            Some(a) => a.name.to_string(),
            None => super::name(
                args.first().map(Vec::as_slice),
                job.first().map(|p| p.name.as_str()),
            ),
        };
        let cwd = job
            .first()
            .and_then(|p| self.procs.cwd(p.pid))
            .or_else(|| self.procs.cwd(root.pid));
        let tab = link::Tab {
            emulator: 0,
            shell: root.pid,
            start: root.start,
            tty: pane.tty.clone(),
            dir: None,
            cwd: None,
            program: program.clone(),
            agent: agent.is_some(),
            at_prompt: agent.is_none() && root.tpgid == root.pgrp,
            job: Vec::new(),
            size: None,
            own,
        };
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let hash = hasher.finish();
        let read = || {
            let mut read = screen::read(text);
            if let Some(screen::Question::Whole(q)) = &mut read.question {
                *q = clean(q);
            }
            read
        };
        let mut track = match self.panes.remove(id).map(|h| h.track) {
            Some(track) if track.hash == hash => track,
            Some(track) => {
                let screen = read();
                Track {
                    hash,
                    limit: super::limited(track.limit, screen.limit, now / 1000),
                    screen,
                    tail: tail(text),
                    changed: Some(now),
                    ..track
                }
            }
            None => {
                let screen = read();
                Track {
                    hash,
                    limit: super::limited(None, screen.limit, now / 1000),
                    screen,
                    tail: tail(text),
                    changed: None,
                    state: State::Idle,
                    since: 0,
                    question: None,
                    pending: None,
                }
            }
        };
        let observed = observe(&track, Some(&tab), None, now);
        settle(&mut track, observed, now);
        let seen = Terminal {
            element: element(id),
            tty: Some(pane.tty.clone()),
            cwd: cwd.map(|c| clean(&c)),
            program: clean(&program),
            agent: agent.is_some(),
            state: track.state,
            since: track.since,
            question: track.question.clone(),
            limit: track.limit().filter(|_| agent.is_some()),
            tail: track.tail.clone(),
            own,
        };
        let held = Held {
            pane,
            track,
            seen: seen.clone(),
        };
        self.panes.insert(id.to_string(), held);
        seen
    }

    /// The pane called `id` as last seen.
    pub(crate) fn seen(&self, id: &str) -> Option<Terminal> {
        self.panes.get(id).map(|h| h.seen.clone())
    }

    /// The last `lines` of a pane, or what an agent with no terminal wrote.
    pub(crate) fn content(&mut self, id: &str, lines: usize) -> Result<String> {
        if let Some(held) = self.panes.get(id) {
            let pane = held.pane.clone();
            let text = self.procs.capture(&pane, lines);
            return Ok(clean(&text.ok_or_else(|| anyhow!("the pane is gone"))?));
        }
        let p = self.process(id)?;
        let command = clean(&self.command(&p).join(" "));
        Ok(match self.procs.output(p.pid) {
            Some(out) => {
                let all: Vec<&str> = out.lines().collect();
                let end = clean(&all[all.len().saturating_sub(lines)..].join("\n"));
                format!("command: {command}\n{end}")
            }
            None => format!("command: {command}\nit has no screen, and its output goes to no file"),
        })
    }

    /// The process an id names, if it is still that one.
    fn process(&mut self, id: &str) -> Result<Process> {
        let (pid, start) = process_of(id).with_context(|| format!("there is no `{id}`"))?;
        self.procs
            .all()
            .into_iter()
            .find(|p| p.pid == pid && p.start == start)
            .ok_or_else(|| anyhow!("that agent has finished"))
    }

    /// Sends one act to a pane, if it is still the pane that was seen.
    pub(crate) fn pressed(&mut self, id: &str, act: &Act) -> Result<()> {
        let pane = self
            .panes
            .get(id)
            .context("there is no such pane")?
            .pane
            .clone();
        let same = self
            .procs
            .all()
            .iter()
            .any(|p| format!("m-{}-{}", p.pid, p.start) == id);
        if !same {
            bail!("the pane is gone");
        }
        self.procs.press(&pane, act)
    }

    /// Ends what `id` runs: the job in a terminal's foreground, or the agent.
    /// `terminals` are the windows' as just scanned.
    pub(crate) fn finish(&mut self, id: &str, terminals: &[Terminal]) -> Result<()> {
        if process_of(id).is_some() {
            let p = self.process(id)?;
            let me = self.procs.me();
            let all = self.procs.all();
            let by_pid = all.iter().map(|p| (p.pid, p)).collect();
            if matches!(self.science(&p, &by_pid), Some(Origin::Science { .. })) {
                bail!("Science runs it; cancel the run there");
            }
            if subtree(p.pid, &self.procs.all()).contains(&me) {
                bail!("Autopilot runs inside it");
            }
            return self.procs.end(i64::from(p.pid));
        }
        let terminal = match window_of(id) {
            Some(element) => terminals.iter().find(|t| t.element == element).cloned(),
            None => self.seen(id),
        };
        let terminal = terminal.ok_or_else(|| anyhow!("that terminal is gone"))?;
        if terminal.own {
            bail!("Autopilot runs inside this terminal");
        }
        let tty = terminal
            .tty
            .context("which process is in this terminal cannot be told")?;
        // The pty's first process leads it; its foreground group is the job.
        let shell = self
            .procs
            .all()
            .into_iter()
            .filter(|p| p.tty.as_ref() == Some(&tty))
            .min_by_key(|p| (p.start, p.pid))
            .context("nothing runs there")?;
        if shell.tpgid <= 1 || (shell.tpgid == shell.pgrp && !terminal.agent) {
            bail!("nothing is running there to stop");
        }
        self.procs.end(-i64::from(shell.tpgid))
    }

    /// Starts an agent or a shell in `folder`; gives the new pane's id.
    pub(crate) fn begin(&mut self, folder: &str, program: &str) -> Result<String> {
        let agent = screen::AGENTS.iter().any(|a| a.bins.contains(&program));
        if !agent && !SHELLS.contains(&program) {
            bail!("`{program}` is not an agent or a shell");
        }
        if !Path::new(folder).is_absolute() || !Path::new(folder).is_dir() {
            bail!("`{folder}` is not a folder here");
        }
        let pid = self.procs.start(folder, program)?;
        let found = self.procs.all().into_iter().find(|p| p.pid == pid);
        let start = found
            .ok_or_else(|| anyhow!("{program} ended as soon as it started"))?
            .start;
        Ok(format!("m-{pid}-{start}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_build_a_test_or_a_training_run_is_a_job() {
        for (command, named) in [
            ("cargo +nightly test -p x", Some("cargo test")),
            ("/usr/bin/make -j8", Some("make")),
            ("hanzo-engine train --steps 9", Some("hanzo-engine train")),
            ("docker build .", Some("docker build")),
            ("docker run x", None),
            ("hanzo-engine serve", None),
            ("cargo", None),
            ("npm install", None),
            ("vim Makefile", None),
        ] {
            let args: Vec<String> = command.split(' ').map(str::to_string).collect();
            assert_eq!(job(&args).as_deref(), named, "{command}");
        }
        assert_eq!(job(&[]), None);
    }

    #[test]
    fn an_id_names_a_process_a_window_or_neither() {
        assert_eq!(process_of("p-41-99"), Some((41, 99)));
        assert_eq!(window_of("w-100-1f"), Some(31));
        for id in ["m-41-99", "p-41", "p--1", "p-a-1", "h-t1"] {
            assert_eq!(process_of(id), None, "{id}");
        }
        for id in ["w-100", "w-100-zz", "m-1-2", "p-1-2"] {
            assert_eq!(window_of(id), None, "{id}");
        }
        let run = "/var/hanzod/research/workspaces/run_7/src";
        assert_eq!(run_of(run).as_deref(), Some("run_7"));
        assert_eq!(run_of("/var/hanzod/research/workspaces/"), None);
        assert_eq!(run_of("/home/ada/app"), None);
    }

    #[test]
    fn the_branch_is_read_from_a_checkout_and_from_a_linked_worktree() {
        let home = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = home.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("repo/.git/HEAD", "ref: refs/heads/feat/x\n");
        write("repo/src/lib.rs", "");
        write("tree/.git", "gitdir: ../repo/.git/worktrees/tree\n");
        write(
            "repo/.git/worktrees/tree/HEAD",
            "0123456789abcdef0123456789abcdef01234567\n",
        );
        let at = |folder: &str| branch(home.path().join(folder).to_str().unwrap());
        assert_eq!(at("repo/src").as_deref(), Some("feat/x"));
        assert_eq!(at("tree").as_deref(), Some("0123456789ab"));
    }
}
