//! The panes of `tmux` and `screen`: found from their servers, read and typed
//! into through their own commands.

use super::procs::{Process, Table};
use crate::Act;
use anyhow::{anyhow, bail, Context as _, Result};
use std::path::PathBuf;
use std::process::Command;

/// One pane or window of a multiplexer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mux {
    /// The server's socket and the pane, `%3`.
    Tmux { socket: PathBuf, pane: String },
    /// The server's pid and the window's number, when it is told.
    Screen {
        session: u32,
        window: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pane {
    pub mux: Mux,
    /// The process the pane was opened with.
    pub pid: u32,
    pub tty: String,
    /// Where it is, as the person knows it: `tmux work:0.1`.
    pub label: String,
}

/// The program on the path, or where package managers put it: a process started
/// by a service has a short path.
fn binary(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from))
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

fn run(name: &str, args: &[&str]) -> Result<String> {
    let program = binary(name).ok_or_else(|| anyhow!("{name} is not installed"))?;
    let out = Command::new(program)
        .args(args)
        .env_remove("TMUX")
        .env_remove("STY")
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| format!("run {name}"))?;
    if !out.status.success() {
        let why = [out.stderr, out.stdout].concat();
        bail!("{name}: {}", String::from_utf8_lossy(&why).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Every tmux socket of this user.
#[cfg(unix)]
fn sockets() -> Vec<PathBuf> {
    // SAFETY: getuid cannot fail.
    let user = unsafe { libc::getuid() };
    let base = std::env::var_os("TMUX_TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    std::fs::read_dir(base.join(format!("tmux-{user}")))
        .map(|dir| dir.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

#[cfg(not(unix))]
fn sockets() -> Vec<PathBuf> {
    Vec::new()
}

/// The first process with a pty down each branch below `root`.
fn terminals(root: u32, all: &[Process]) -> Vec<&Process> {
    let mut queue: Vec<&Process> = all.iter().filter(|p| p.ppid == root).collect();
    let mut out = Vec::new();
    while let Some(p) = queue.pop() {
        if p.tty.is_some() {
            out.push(p);
        } else {
            queue.extend(all.iter().filter(|c| c.ppid == p.pid));
        }
    }
    out.sort_by_key(|p| p.pid);
    out
}

/// The name `-S` gave a screen session, or the server's own pid.
fn named(args: &[String], pid: u32) -> String {
    args.windows(2)
        .find(|w| w[0].starts_with('-') && w[0].ends_with('S'))
        .map_or_else(|| pid.to_string(), |w| w[1].clone())
}

pub(super) fn panes(table: &mut dyn Table, all: &[Process]) -> Vec<Pane> {
    let mut out = Vec::new();
    if all.iter().any(|p| p.name.starts_with("tmux")) {
        const FORMAT: &str =
            "#{pane_id}\t#{pane_pid}\t#{pane_tty}\t#{session_name}:#{window_index}.#{pane_index}";
        for socket in sockets() {
            let Some(path) = socket.to_str() else {
                continue;
            };
            // A socket whose server has gone answers with an error.
            let Ok(list) = run("tmux", &["-S", path, "list-panes", "-a", "-F", FORMAT]) else {
                continue;
            };
            for line in list.lines() {
                let fields: Vec<&str> = line.split('\t').collect();
                let [pane, pid, tty, at] = fields[..] else {
                    continue;
                };
                let Ok(pid) = pid.parse() else {
                    continue;
                };
                out.push(Pane {
                    mux: Mux::Tmux {
                        socket: socket.clone(),
                        pane: pane.into(),
                    },
                    pid,
                    tty: tty.into(),
                    label: format!("tmux {at}"),
                });
            }
        }
    }
    for server in all.iter().filter(|p| p.name.eq_ignore_ascii_case("screen")) {
        let args = table.args(server.pid);
        // The client is `screen`; the server calls itself `SCREEN`.
        if !args.first().is_some_and(|a| a.ends_with("SCREEN")) {
            continue;
        }
        let name = named(&args, server.pid);
        for p in terminals(server.pid, all) {
            let window = table.env(p.pid, "WINDOW");
            out.push(Pane {
                label: match &window {
                    Some(w) => format!("screen {name}:{w}"),
                    None => format!("screen {name}"),
                },
                mux: Mux::Screen {
                    session: server.pid,
                    window,
                },
                pid: p.pid,
                tty: p.tty.clone().unwrap_or_default(),
            });
        }
    }
    out
}

/// `screen -S <pid> [-p <window>] -X <command...>`.
fn screen(session: u32, window: Option<&str>, command: &[&str]) -> Result<()> {
    let session = session.to_string();
    let mut args = vec!["-S", &session];
    if let Some(window) = window {
        args.extend(["-p", window]);
    }
    args.push("-X");
    args.extend(command);
    run("screen", &args).map(drop)
}

/// The last `lines` of `text`, without the blank rows below them.
fn last(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.trim_end().lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

pub(super) fn capture(pane: &Pane, lines: usize) -> Option<String> {
    match &pane.mux {
        Mux::Tmux { socket, pane } => {
            let from = format!("-{lines}");
            let path = socket.to_str()?;
            let args = ["-S", path, "capture-pane", "-p", "-t", pane, "-S", &from];
            run("tmux", &args).ok().map(|text| last(&text, lines))
        }
        Mux::Screen { session, window } => {
            // The server writes the file, after the command has returned.
            let file = zapd::runtime_dir().join(format!("screen.{session}.{}", std::process::id()));
            let _ = std::fs::remove_file(&file);
            let command = ["hardcopy", "-h", file.to_str()?];
            screen(*session, window.as_deref(), &command).ok()?;
            let mut text = None;
            for _ in 0..50 {
                std::thread::sleep(std::time::Duration::from_millis(4));
                match std::fs::read(&file) {
                    Ok(bytes) if !bytes.is_empty() => {
                        text = Some(last(&String::from_utf8_lossy(&bytes), lines));
                        break;
                    }
                    _ => {}
                }
            }
            let _ = std::fs::remove_file(&file);
            text
        }
    }
}

/// `screen`'s `stuff` expands `\`, `^` and `$`.
fn stuffed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '^' | '$') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A key by `tmux`'s name and as the bytes `screen` stuffs.
fn key(chord: &[String]) -> Result<(&'static str, &'static str)> {
    Ok(match chord.join("+").as_str() {
        "enter" => ("Enter", "\\015"),
        "escape" => ("Escape", "\\033"),
        "up" => ("Up", "\\033[A"),
        "down" => ("Down", "\\033[B"),
        other => bail!("a pane is not sent `{other}`"),
    })
}

pub(super) fn press(pane: &Pane, act: &Act) -> Result<()> {
    match &pane.mux {
        Mux::Tmux { socket, pane } => {
            let path = socket.to_str().context("the socket's path")?;
            let mut args = vec!["-S", path, "send-keys", "-t", pane];
            match act {
                Act::Type { text } => args.extend(["-l", "--", text]),
                Act::Keys { chord } => args.push(key(chord)?.0),
                _ => bail!("a pane takes only text and keys"),
            }
            run("tmux", &args).map(drop)
        }
        Mux::Screen { session, window } => {
            let bytes = match act {
                Act::Type { text } => stuffed(text),
                Act::Keys { chord } => key(chord)?.1.to_string(),
                _ => bail!("a pane takes only text and keys"),
            };
            screen(*session, window.as_deref(), &["stuff", &bytes])
        }
    }
}

/// A detached tmux session running `program` in `folder`; gives its pane's pid.
pub(super) fn start(folder: &str, program: &str) -> Result<u32> {
    let found = binary(program).ok_or_else(|| anyhow!("{program} is not installed"))?;
    let found = found.to_str().context("the program's path")?;
    let mut args = vec!["new-session", "-d", "-x", "200", "-y", "50"];
    args.extend(["-c", folder, "-P", "-F", "#{pane_pid}", found]);
    let out = run("tmux", &args)?;
    out.trim().parse().context("tmux gave no pane")
}
