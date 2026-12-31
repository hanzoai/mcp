//! Every terminal on the desktop, what runs in it and what it is waiting for.

pub(crate) mod lines;
mod link;
mod mux;
mod procs;
mod screen;
#[cfg(test)]
mod tests;

pub(crate) use procs::host;
pub(crate) use screen::{secret_ask, typed};
use screen::{Question, Reset};

use crate::{Element, Limit, Native, State, Terminal};
use anyhow::Result;
use link::{Shown, Tab};
use procs::{Process, Table};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Characters read from each terminal.
const READ: usize = 4000;
/// How long a new state must hold before it is reported.
const SETTLE_MS: u64 = 1000;
/// How long after its text last changed a terminal still counts as moving.
const MOVING_MS: u64 = 2000;
/// Lines kept in `tail`.
const TAIL: usize = 12;

/// Full-screen programs that sit waiting for the person.
const PASSIVE: &[&str] = &[
    "vi", "vim", "nvim", "nano", "emacs", "helix", "hx", "less", "more", "man", "top", "htop",
    "btop", "ssh", "mosh", "tmux", "screen",
];
/// Programs named with their subcommand: `go test`, `cargo build`.
const COMMANDS: &[&str] = &[
    "go", "cargo", "npm", "pnpm", "yarn", "bun", "git", "docker", "kubectl", "make", "uv", "hanzo",
];

/// A secret assigned to a name the log redactor does not list.
static ASSIGNED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?P<k>\b[\w\-]*(token|secret|passwd|password|credential|_key|_pwd)[\w\-]*[ \t]*[=:][ \t]*|--(password|token|secret|key)[ \t=]+)(?P<v>"[^"\n]*"|'[^'\n]*'|[^\s"'\[]\S*)"#).ok()
});

/// `text` with secrets removed. Everything that leaves this module or is
/// stored passes through here.
pub(crate) fn clean(text: &str) -> String {
    let once = hanzo_redact::redact(text);
    match ASSIGNED.as_ref() {
        Some(re) => re
            .replace_all(&once, format!("${{k}}{}", hanzo_redact::REDACTED))
            .into_owned(),
        None => once.into_owned(),
    }
}

/// What is remembered about one terminal between scans.
struct Track {
    hash: u64,
    screen: screen::Screen,
    tail: String,
    /// When its text last changed, if it ever did while watched.
    changed: Option<u64>,
    state: State,
    since: u64,
    question: Option<String>,
    pending: Option<(State, u64)>,
    /// The limit last seen, and when it was settled to lift.
    limit: Option<(Reset, Limit)>,
}

/// How long past its time a limit that reads the same is still the same one.
const SAME: u64 = 3600;

/// The limit to keep after a screen that says `said` at `now`, in Unix seconds.
/// Its time is settled at the first sighting and kept while it says the same.
fn limited(held: Option<(Reset, Limit)>, said: Option<Reset>, now: u64) -> Option<(Reset, Limit)> {
    let Some(said) = said else {
        return held;
    };
    held.filter(|(was, l)| *was == said && l.until.is_none_or(|u| now < u + SAME))
        .or_else(|| {
            let seen = chrono::DateTime::from_timestamp(i64::try_from(now).ok()?, 0)?;
            let until = said.until(seen.with_timezone(&chrono::Local));
            Some((said, Limit { until }))
        })
}

impl Track {
    /// The limit on the screen now.
    fn limit(&self) -> Option<Limit> {
        self.screen.limit.and(self.limit).map(|held| held.1)
    }
}

/// Watches the desktop's terminals. Call `scan` about once a second.
pub struct Watch {
    procs: Box<dyn Table>,
    tracks: HashMap<u64, Track>,
    /// Settled pairs: element to the shell's pid and start time.
    links: HashMap<u64, (u32, u64)>,
    /// The process that drew each element.
    emulators: HashMap<u64, u32>,
    panes: HashMap<String, lines::Held>,
    /// Agents with no terminal.
    quiet: HashMap<u32, lines::Idle>,
    /// Command lines, by pid, with what tells a reused pid or an exec apart.
    commands: HashMap<u32, ((u64, String), Vec<String>)>,
    reported: Vec<crate::Reported>,
}

impl Default for Watch {
    fn default() -> Self {
        Self::over(Box::new(procs::System::default()))
    }
}

impl Watch {
    pub fn new() -> Self {
        Self::default()
    }

    fn over(procs: Box<dyn Table>) -> Self {
        Self {
            procs,
            tracks: HashMap::new(),
            links: HashMap::new(),
            emulators: HashMap::new(),
            panes: HashMap::new(),
            quiet: HashMap::new(),
            commands: HashMap::new(),
            reported: Vec::new(),
        }
    }

    /// Every terminal as it is now.
    pub fn scan(&mut self, native: &mut dyn Native) -> Result<Vec<Terminal>> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.scan_at(native, now)
    }

    fn scan_at(&mut self, native: &mut dyn Native, now: u64) -> Result<Vec<Terminal>> {
        let elements = native.terminals()?;
        // Titles are evidence, not a requirement: without them fewer terminals match.
        let windows = native.windows().unwrap_or_default();

        let mut seen: Vec<(Element, Option<String>)> = Vec::new();
        for element in elements {
            // A terminal that closes mid-scan, or refuses to be read, is left out.
            let Ok(text) = native.text(element.id, READ) else {
                continue;
            };
            let title = title_of(&element, &windows, &seen);
            let mut hasher = DefaultHasher::new();
            (&text, &title).hash(&mut hasher);
            let hash = hasher.finish();
            match self.tracks.get_mut(&element.id) {
                Some(track) if track.hash == hash => {}
                old => {
                    // Only what is handed on is redacted: the question and
                    // the tail. The rest of the screen is dropped here.
                    let mut screen = screen::read(&text);
                    if let Some(Question::Whole(q)) = &mut screen.question {
                        *q = clean(q);
                    }
                    let tail = tail(&text);
                    match old {
                        Some(track) => {
                            // A question covers the agent's frame; only a shell's
                            // prompt says the agent is gone.
                            if screen.agent.is_none() && screen.prompt.is_none() {
                                screen.agent = track.screen.agent;
                            }
                            track.limit = limited(track.limit, screen.limit, now / 1000);
                            track.hash = hash;
                            track.screen = screen;
                            track.tail = tail;
                            track.changed = Some(now);
                        }
                        None => {
                            let track = Track {
                                limit: limited(None, screen.limit, now / 1000),
                                hash,
                                screen,
                                tail,
                                changed: None,
                                state: State::Idle,
                                since: 0,
                                question: None,
                                pending: None,
                            };
                            self.tracks.insert(element.id, track);
                        }
                    }
                }
            }
            seen.push((element, title));
        }
        let live: HashSet<u64> = seen.iter().map(|(e, _)| e.id).collect();
        self.tracks.retain(|id, _| live.contains(id));
        self.links.retain(|id, _| live.contains(id));

        let tabs = self.tabs(&seen);
        let shown: Vec<Shown> = seen
            .iter()
            .filter_map(|(e, title)| {
                let screen = &self.tracks.get(&e.id)?.screen;
                Some(Shown {
                    element: e.id,
                    emulator: e.pid,
                    title: title.as_deref(),
                    screen,
                    width: e.rect.w,
                    height: e.rect.h,
                })
            })
            .collect();
        let known: Vec<Option<usize>> = shown
            .iter()
            .map(|s| {
                let &(shell, start) = self.links.get(&s.element)?;
                tabs.iter()
                    .position(|t| t.shell == shell && t.start == start)
            })
            .collect();
        let pairs = link::pair(
            &shown,
            &tabs,
            &known,
            &self.procs.host(),
            &self.procs.home(),
        );
        drop(shown);
        self.emulators = seen.iter().map(|(e, _)| (e.id, e.pid)).collect();
        self.links.clear();
        for ((element, _), pair) in seen.iter().zip(&pairs) {
            if let Some(tab) = pair.and_then(|t| tabs.get(t)) {
                self.links.insert(element.id, (tab.shell, tab.start));
            }
        }

        let mut out = Vec::with_capacity(seen.len());
        for ((element, title), pair) in seen.iter().zip(pairs) {
            let tab = pair.and_then(|t| tabs.get(t));
            let Some(track) = self.tracks.get_mut(&element.id) else {
                continue;
            };
            let observed = observe(track, tab, title.as_deref(), now);
            settle(track, observed, now);
            let named = title.as_deref().and_then(link::shell_title);
            let program = match tab {
                Some(t) => t.program.clone(),
                None => track
                    .screen
                    .agent
                    .map(str::to_string)
                    .or_else(|| {
                        let command = named.and_then(|n| n.2)?.split_whitespace().next()?;
                        Some(command.to_string())
                    })
                    .unwrap_or_else(shell),
            };
            let cwd = tab
                .and_then(|t| t.cwd.clone())
                .or_else(|| named.map(|n| n.1.to_string()));
            out.push(Terminal {
                element: element.id,
                tty: tab.map(|t| t.tty.clone()),
                cwd: cwd.map(|c| clean(&c)),
                agent: tab.map_or(screen::agent(&program).is_some(), |t| t.agent),
                program: clean(&program),
                state: track.state,
                since: track.since,
                question: track.question.clone(),
                limit: track
                    .limit()
                    .filter(|_| tab.map_or(track.screen.agent.is_some(), |t| t.agent)),
                tail: track.tail.clone(),
                // Unplaced beside a tab this process runs in, it may be that one.
                own: tab.map_or(
                    tabs.iter().any(|t| t.own && t.emulator == element.pid),
                    |t| t.own,
                ),
            });
        }
        Ok(out)
    }

    /// The tabs of every emulator that owns one of these elements.
    fn tabs(&mut self, seen: &[(Element, Option<String>)]) -> Vec<Tab> {
        let mut roots: Vec<u32> = seen.iter().map(|(e, _)| e.pid).filter(|&p| p > 1).collect();
        roots.sort_unstable();
        roots.dedup();
        if roots.is_empty() {
            return Vec::new();
        }
        let all = self.procs.under(&roots);
        let mut children: HashMap<u32, Vec<&Process>> = HashMap::new();
        for p in &all {
            children.entry(p.ppid).or_default().push(p);
        }
        let below = |pid: u32| {
            let mut queue = vec![pid];
            let mut out = Vec::new();
            while let Some(next) = queue.pop() {
                for child in children.get(&next).into_iter().flatten() {
                    queue.push(child.pid);
                    out.push(*child);
                }
            }
            out
        };
        let me = self.procs.me();
        let mut out = Vec::new();
        for &emulator in &roots {
            // The first process down each branch that has a pty leads a tab.
            // What runs below it on further ptys belongs to that tab.
            let mut queue: Vec<&Process> = children.get(&emulator).cloned().unwrap_or_default();
            while let Some(process) = queue.pop() {
                let Some(tty) = process.tty.clone() else {
                    queue.extend(children.get(&process.pid).into_iter().flatten());
                    continue;
                };
                let shell = match children.get(&process.pid).map(Vec::as_slice) {
                    Some([only]) if process.name == "login" && only.tty == process.tty => *only,
                    _ => process,
                };
                let under = below(shell.pid);
                let at_prompt = shell.tpgid == shell.pgrp;
                let mut job: Vec<&Process> = if at_prompt {
                    vec![shell]
                } else {
                    under
                        .iter()
                        .copied()
                        .filter(|p| p.pgrp == shell.tpgid && p.tty == shell.tty)
                        .collect()
                };
                // The group's leader first: it names the job.
                job.sort_by_key(|p| (p.pid != p.pgrp, p.pid));
                let args: Vec<Vec<String>> = job.iter().map(|p| self.procs.args(p.pid)).collect();
                let agent = if at_prompt {
                    None
                } else {
                    args.iter().find_map(|a| screen::running(a))
                };
                let program = match agent {
                    Some(a) => a.name.to_string(),
                    None => name(
                        args.first().map(Vec::as_slice),
                        job.first().map(|p| p.name.as_str()),
                    ),
                };
                let dir = self.procs.cwd(shell.pid);
                let cwd = job
                    .first()
                    .and_then(|p| self.procs.cwd(p.pid))
                    .or_else(|| dir.clone());
                out.push(Tab {
                    emulator,
                    shell: shell.pid,
                    start: shell.start,
                    size: self.procs.size(&tty),
                    tty,
                    dir,
                    cwd,
                    program,
                    agent: agent.is_some(),
                    at_prompt,
                    own: shell.pid == me || under.iter().any(|p| p.pid == me),
                    job: args,
                });
            }
        }
        out.sort_by_key(|t| t.shell);
        out
    }
}

/// The name of the person's shell, for a terminal where nothing else is known
/// to run.
fn shell() -> String {
    std::env::var("SHELL")
        .ok()
        .and_then(|s| s.rsplit('/').next().map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "shell".to_string())
}

/// `go test`, `vim`, `zsh`.
fn name(args: Option<&[String]>, comm: Option<&str>) -> String {
    let args = args.unwrap_or_default();
    let first = args
        .first()
        .map_or_else(|| comm.unwrap_or("terminal"), String::as_str);
    let first = first
        .rsplit('/')
        .next()
        .unwrap_or(first)
        .trim_start_matches('-');
    let first = first.split_whitespace().next().unwrap_or("terminal");
    match args.get(1) {
        Some(sub)
            if COMMANDS.contains(&first)
                && sub.chars().all(|c| c.is_ascii_lowercase() || c == '-')
                && !sub.starts_with('-') =>
        {
            format!("{first} {sub}")
        }
        _ => first.to_string(),
    }
}

/// The tab's title: the element's own name where the platform gives one, else
/// the window's title when this is the only terminal showing in it.
fn title_of(
    element: &Element,
    windows: &[crate::Window],
    before: &[(Element, Option<String>)],
) -> Option<String> {
    let own = element.name.trim();
    if !own.is_empty() && !own.eq_ignore_ascii_case("terminal") {
        return Some(own.to_string());
    }
    let shared = before
        .iter()
        .any(|(e, _)| e.window == element.window && e.showing);
    (element.showing && (element.focused || !shared))
        .then(|| {
            windows
                .iter()
                .find(|w| w.id == element.window)
                .map(|w| w.title.clone())
        })
        .flatten()
}

/// The last lines, redacted. More than are kept go to the redactor, so a key
/// block that began above them is still recognised.
fn tail(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    let near = clean(&lines[lines.len().saturating_sub(3 * TAIL)..].join("\n"));
    let near: Vec<&str> = near.lines().collect();
    near[near.len().saturating_sub(TAIL)..].join("\n")
}

fn observe(track: &Track, tab: Option<&Tab>, title: Option<&str>, now: u64) -> State {
    let screen = &track.screen;
    let moving = track
        .changed
        .is_some_and(|c| now.saturating_sub(c) < MOVING_MS);
    if screen.question.is_some() {
        return State::Asking;
    }
    let spinning = title
        .and_then(|t| t.chars().next())
        .is_some_and(|c| ('\u{2800}'..='\u{28FF}').contains(&c));
    let agent = tab.map_or(screen.agent.is_some(), |t| t.agent);
    let limited = track
        .limit()
        .is_some_and(|l| l.until.is_none_or(|u| u > now / 1000));
    let idle = if agent && limited {
        State::Waiting
    } else if screen.failed || screen.broken {
        State::Failed
    } else {
        State::Idle
    };
    let at_prompt = tab.map_or(screen.prompt.is_some(), |t| t.at_prompt);
    if at_prompt {
        // A shell builtin prints without a job of its own.
        let printing = moving && screen.prompt.is_none();
        return if printing { State::Working } else { idle };
    }
    if screen.busy || spinning {
        return State::Working;
    }
    let waits = agent || tab.is_none_or(|t| PASSIVE.contains(&t.program.as_str()));
    if waits && !moving {
        idle
    } else {
        State::Working
    }
}

/// Debounce. Work and a vanished question show at once; anything else must hold.
fn settle(track: &mut Track, observed: State, now: u64) {
    let first = track.since == 0;
    let now_s = now / 1000;
    if observed == track.state && !first {
        track.pending = None;
    } else {
        let at_once = first || observed == State::Working || track.state == State::Asking;
        let held = match track.pending {
            Some((state, from)) if state == observed => now.saturating_sub(from) >= SETTLE_MS,
            _ => {
                track.pending = Some((observed, now));
                false
            }
        };
        if at_once || held {
            track.state = observed;
            track.since = now_s;
            track.pending = None;
        }
    }
    // Only what is on the screen now is ever offered as the question, and only
    // when all of it is: `Asking` with none is a question to read in person.
    track.question = match &track.screen.question {
        Some(Question::Whole(q)) if track.state == State::Asking => Some(q.clone()),
        _ => None,
    };
}
