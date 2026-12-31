//! Which pty is each accessibility element. Terminals do not say, so it is
//! decided on evidence, and only when exactly one pty fits: a wrong answer
//! would send one agent's keystrokes to another.

use super::screen::{self, Screen};

/// Programs whose screen and title come from somewhere else.
const OPAQUE: &[&str] = &[
    "ssh",
    "mosh",
    "mosh-client",
    "tmux",
    "screen",
    "docker",
    "podman",
    "kubectl",
    "su",
    "sudo",
];

/// A terminal tab as the process table knows it.
#[derive(Clone, Debug)]
pub(crate) struct Tab {
    /// The terminal emulator that owns it.
    pub emulator: u32,
    pub shell: u32,
    pub start: u64,
    pub tty: String,
    /// The shell's directory.
    pub dir: Option<String>,
    /// The foreground job's directory, else the shell's.
    pub cwd: Option<String>,
    pub program: String,
    pub agent: bool,
    /// Nothing runs in the foreground.
    pub at_prompt: bool,
    /// The argument list of each process in the foreground job.
    pub job: Vec<Vec<String>>,
    pub size: Option<(u16, u16)>,
    pub own: bool,
}

/// What an element shows.
pub(crate) struct Shown<'a> {
    pub element: u64,
    pub emulator: u32,
    pub title: Option<&'a str>,
    pub screen: &'a Screen,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Fit {
    /// The evidence says it is not this one.
    Never,
    /// Nothing against, nothing for.
    Open,
    /// Something this element shows agrees.
    Some,
    /// The title names this directory and this command line.
    Full,
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn expand(dir: &str, home: &str) -> String {
    match dir.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
        _ => dir.to_string(),
    }
}

/// `user@host:dir [command]`, the title shells set.
pub(crate) fn shell_title(title: &str) -> Option<(&str, &str, Option<&str>)> {
    let (who, rest) = title.split_once(':')?;
    let (user, host) = who.split_once('@')?;
    let word =
        |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "._-".contains(c));
    if !word(user) || !word(host) {
        return None;
    }
    let rest = rest.trim_start();
    let (dir, command) = match rest.split_once(" [") {
        Some((dir, cmd)) => (dir, cmd.strip_suffix(']')),
        None => (rest.trim_end(), None),
    };
    (dir.starts_with(['~', '/'])).then_some((host, dir, command.map(str::trim)))
}

/// How the command line in a title relates to what the job runs: `Full` when a
/// process has exactly these arguments, `Some` when it has added to them (a
/// program that restarts itself does), `Never` otherwise.
fn runs(command: &str, job: &[Vec<String>]) -> Fit {
    let want: Vec<&str> = command.split_whitespace().collect();
    let Some((first, rest)) = want.split_first() else {
        return Fit::Never;
    };
    let fits = job.iter().map(|args| {
        // An interpreter runs the script named second.
        let after = (0..args.len().min(2)).find_map(|i| {
            let name = base(&args[i]);
            let name = name.strip_suffix(".js").unwrap_or(name);
            (name == base(first)).then(|| &args[i + 1..])
        });
        match after {
            Some(a) if a.iter().map(String::as_str).eq(rest.iter().copied()) => Fit::Full,
            Some(a) if a.len() > rest.len() && a.iter().zip(rest).all(|(a, b)| a == b) => Fit::Some,
            _ => Fit::Never,
        }
    });
    fits.max().unwrap_or(Fit::Never)
}

fn opaque(tab: &Tab) -> bool {
    !tab.at_prompt && OPAQUE.contains(&base(&tab.program))
}

/// How well one tab explains what one element shows.
pub(crate) fn fit(shown: &Shown, tab: &Tab, host: &str, home: &str) -> Fit {
    if shown.emulator != tab.emulator {
        return Fit::Never;
    }
    let mut best = Fit::Open;
    let short = |h: &str| h.split('.').next().unwrap_or(h).to_ascii_lowercase();
    let title = shown.title.unwrap_or_default();
    if let Some((on, dir, command)) = shell_title(title) {
        if short(on) != short(host) {
            // A title set from another machine: only a connection can show it.
            let reaches = opaque(tab) && tab.job.iter().flatten().any(|a| a.contains(on));
            return if reaches { Fit::Some } else { Fit::Never };
        }
        if !opaque(tab) || command.is_some() {
            if tab.dir.as_deref().is_some_and(|d| d != expand(dir, home)) {
                return Fit::Never;
            }
            let said = match command {
                Some(_) if tab.at_prompt => Fit::Never,
                Some(c) => runs(c, &tab.job),
                None => Fit::Some,
            };
            if said == Fit::Never {
                return Fit::Never;
            }
            if tab.dir.is_some() {
                best = said;
            }
        }
    } else if let Some(glyph) = title.chars().next() {
        let spinner = ('\u{2800}'..='\u{28FF}').contains(&glyph);
        let owner = screen::AGENTS.iter().find(|a| a.title.contains(&glyph));
        if spinner || owner.is_some() {
            if !opaque(tab) {
                if !tab.agent || owner.is_some_and(|a| a.name != tab.program) {
                    return Fit::Never;
                }
                best = Fit::Some;
            }
            // Codex ends its title with the directory's name.
            if let Some((_, dir)) = title.rsplit_once(" | ") {
                match tab.cwd.as_deref() {
                    Some(c) if !opaque(tab) && base(c) != dir.trim() => return Fit::Never,
                    _ => {}
                }
            }
        }
    }
    if let Some(name) = shown.screen.agent {
        if !opaque(tab) {
            if tab.program != name {
                return Fit::Never;
            }
            best = best.max(Fit::Some);
        }
    }
    if let Some(dir) = &shown.screen.prompt {
        if !opaque(tab) {
            if !tab.at_prompt {
                return Fit::Never;
            }
            if let (Some(shown), Some(real)) = (dir.as_deref(), tab.dir.as_deref()) {
                let same = if shown.starts_with(['~', '/']) {
                    expand(shown, home) == real
                } else {
                    base(real) == shown
                };
                if !same {
                    return Fit::Never;
                }
                best = best.max(Fit::Some);
            }
        }
    }
    best
}

/// Pairs that only fit each other: `(element index, tab index)`.
fn unique(table: &[Vec<Fit>], least: Fit, elements: &[bool], tabs: &[bool]) -> Vec<(usize, usize)> {
    let free = |e: usize, t: usize| !elements[e] && !tabs[t] && table[e][t] >= least;
    let mut out = Vec::new();
    for e in 0..table.len() {
        let mine: Vec<usize> = (0..tabs.len()).filter(|&t| free(e, t)).collect();
        if let [t] = mine[..] {
            if (0..table.len()).filter(|&o| free(o, t)).count() == 1 {
                out.push((e, t));
            }
        }
    }
    out
}

/// Whether a widget can be showing a pty of this size, given one cell's size
/// measured from the pairs already known.
fn sized(shown: &Shown, tab: &Tab, cell: (f32, f32)) -> bool {
    let Some((rows, cols)) = tab.size else {
        return true;
    };
    if shown.width <= 0 || shown.height <= 0 {
        return true;
    }
    (shown.width as f32 / cell.0 - f32::from(cols)).abs() <= 2.0
        && (shown.height as f32 / cell.1 - f32::from(rows)).abs() <= 2.0
}

/// For each element, the index of its tab, when exactly one fits. `known` holds
/// the pairs settled by earlier scans that the evidence does not contradict.
pub(crate) fn pair(
    shown: &[Shown],
    tabs: &[Tab],
    known: &[Option<usize>],
    host: &str,
    home: &str,
) -> Vec<Option<usize>> {
    let mut table: Vec<Vec<Fit>> = shown
        .iter()
        .map(|s| tabs.iter().map(|t| fit(s, t, host, home)).collect())
        .collect();
    let mut out: Vec<Option<usize>> = vec![None; shown.len()];
    let mut done = vec![false; shown.len()];
    let mut used = vec![false; tabs.len()];
    for (e, k) in known.iter().enumerate() {
        if let Some(t) = *k {
            if table[e][t] != Fit::Never && !used[t] {
                out[e] = Some(t);
                done[e] = true;
                used[t] = true;
            }
        }
    }
    let mut sizes_applied = false;
    loop {
        let mut found = unique(&table, Fit::Full, &done, &used);
        if found.is_empty() {
            // Weaker evidence does not count while a connection that could be
            // showing the same thing is still unaccounted for.
            found = unique(&table, Fit::Some, &done, &used);
            found.retain(|&(e, t)| {
                !(0..tabs.len())
                    .any(|o| o != t && !used[o] && table[e][o] == Fit::Open && opaque(&tabs[o]))
            });
        }
        if found.is_empty() {
            if sizes_applied {
                return out;
            }
            sizes_applied = true;
            let mut cells: Vec<(f32, f32)> = (0..shown.len())
                .filter_map(|e| {
                    let (rows, cols) = tabs[out[e]?].size?;
                    let s = &shown[e];
                    (s.width > 0 && s.height > 0 && rows > 0).then(|| {
                        (
                            s.width as f32 / f32::from(cols),
                            s.height as f32 / f32::from(rows),
                        )
                    })
                })
                .collect();
            cells.sort_by(|a, b| a.0.total_cmp(&b.0));
            if let Some(&cell) = cells.get(cells.len() / 2) {
                for (e, s) in shown.iter().enumerate() {
                    for (t, tab) in tabs.iter().enumerate() {
                        if !sized(s, tab, cell) {
                            table[e][t] = Fit::Never;
                        }
                    }
                }
            }
            continue;
        }
        for (e, t) in found {
            out[e] = Some(t);
            done[e] = true;
            used[t] = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(program: &str, job: &str) -> Tab {
        Tab {
            emulator: 100,
            shell: 1,
            start: 1,
            tty: "/dev/pts/1".into(),
            dir: Some("/home/ada/api".into()),
            cwd: Some("/home/ada/api".into()),
            program: program.into(),
            agent: matches!(program, "claude" | "codex"),
            at_prompt: job.is_empty(),
            job: if job.is_empty() {
                Vec::new()
            } else {
                vec![job.split(' ').map(str::to_string).collect()]
            },
            size: None,
            own: false,
        }
    }

    fn shown<'a>(title: &'a str, screen: &'a Screen) -> Shown<'a> {
        Shown {
            element: 1,
            emulator: 100,
            title: Some(title),
            screen,
            width: 0,
            height: 0,
        }
    }

    #[test]
    fn only_a_title_a_shell_sets_names_a_directory() {
        assert_eq!(shell_title("ada@box:~/app"), Some(("box", "~/app", None)));
        assert_eq!(
            shell_title("ada@box.lan: /srv [go test]"),
            Some(("box.lan", "/srv", Some("go test")))
        );
        for title in [
            "Fix: the parser",
            "ada@box:notes",
            "the ada@box:~/app",
            "ada@:~",
            "~/app",
        ] {
            assert_eq!(shell_title(title), None, "{title}");
        }
    }

    #[test]
    fn a_title_s_command_fits_a_job_only_by_its_program_and_arguments() {
        for (command, job, fit) in [
            ("agy --yolo", "agy --yolo", Fit::Full),
            ("codex", "node /usr/lib/codex.js", Fit::Full),
            ("agy --yolo", "/usr/bin/agy --yolo -c", Fit::Some),
            ("agy --yolo -c", "agy --yolo", Fit::Never),
            ("agy -c", "agy --yolo", Fit::Never),
            ("rm x", "sh -c rm x", Fit::Never),
            ("", "agy", Fit::Never),
        ] {
            let job = vec![job.split(' ').map(str::to_string).collect()];
            assert_eq!(runs(command, &job), fit, "{command} / {job:?}");
        }
    }

    #[test]
    fn evidence_against_a_tab_rules_it_out() {
        let blank = Screen::default();
        let prompt = screen::read("ada@box:~/web$ ");
        let claude = tab("claude", "claude");
        let codex = tab("codex", "codex");
        let shell = tab("zsh", "");
        let build = tab("make", "make");
        for (title, screen, tab) in [
            ("ada@box:~/web", &blank, &shell),
            ("ada@box:~/api [make]", &blank, &shell),
            ("ada@box:~/api [make all]", &blank, &build),
            ("ada@far:~/api", &blank, &shell),
            ("⠋ working", &blank, &build),
            ("⠋ fix | web", &blank, &codex),
            ("", &prompt, &shell),
            ("", &prompt, &claude),
        ] {
            let found = fit(&shown(title, screen), tab, "box", "/home/ada");
            assert_eq!(found, Fit::Never, "{title:?} over {}", tab.program);
        }
        let mut elsewhere = shown("", &blank);
        elsewhere.emulator = 200;
        assert_eq!(fit(&elsewhere, &shell, "box", "/home/ada"), Fit::Never);
        let ssh = tab("ssh", "ssh ada@far");
        let there = shown("ada@far:~/api", &blank);
        assert_eq!(fit(&there, &ssh, "box", "/home/ada"), Fit::Some);
    }

    #[test]
    fn a_settled_tab_is_given_to_one_element_and_dropped_when_ruled_out() {
        let blank = Screen::default();
        let tabs = [tab("zsh", "")];
        let two = [shown("", &blank), shown("", &blank)];
        let kept = pair(&two, &tabs, &[Some(0), Some(0)], "box", "/home/ada");
        assert_eq!(kept, [Some(0), None]);
        let moved = [shown("ada@box:~/web", &blank)];
        let kept = pair(&moved, &tabs, &[Some(0)], "box", "/home/ada");
        assert_eq!(kept, [None]);
    }
}
