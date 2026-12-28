//! What one command risks when nobody is watching it: the strict reading, for a
//! caller that runs or approves a command on a person's behalf.
//!
//! `classify` answers "does this stay within the task". `grade` answers "may
//! this run unasked", and answers from lists: a command is `Read` only when its
//! program, every flag and every argument is on that program's list. The
//! grammar is words, plain quotes, `;`, newline, `&&`, `||`, `|` and two
//! harmless redirections. Anything else, anywhere, is `Final`.

use crate::Context;
use std::path::{Path, PathBuf};

/// Ordered: a command line is graded as the highest of its commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Grade {
    /// Changes nothing and reads nothing outside the folder.
    Read,
    /// Changes the folder in a way that can be taken back.
    Undo,
    /// A build or test: it runs the folder's own code. A person may allow this
    /// exact command in this folder for good.
    Once,
    /// Unknown, or cannot be taken back.
    Final,
}

/// The longest command read.
const LONGEST: usize = 4096;

/// Grades `command` as typed in `ctx.cwd`. With no folder nothing that names a
/// file is allowed.
pub fn grade(command: &str, ctx: &Context) -> Grade {
    let Some(commands) = split(command) else {
        return Grade::Final;
    };
    let place = Place::new(ctx);
    commands
        .iter()
        .map(|words| one(words, &place))
        .max()
        .unwrap_or(Grade::Final)
}

/// The words of each command, read as every POSIX shell reads this subset.
/// `None` for anything outside it.
fn split(source: &str) -> Option<Vec<Vec<String>>> {
    // Characters that expand, substitute, escape or group are refused wherever
    // they stand, so a quote can only ever mean "these characters as they are".
    let refused = |c: char| {
        !(c == '\n' || c == '\t' || (' '..='~').contains(&c)) || "$`\\!(){}".contains(c)
    };
    if source.len() > LONGEST || source.chars().any(refused) {
        return None;
    }
    let chars: Vec<char> = source.chars().collect();
    let mut commands: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut i = 0;
    // A separator that still waits for its right-hand command.
    let mut open = false;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\'' | '"' => {
                let end = (i + 1..chars.len()).find(|&j| chars[j] == c)?;
                if chars[i + 1..end].contains(&'\n') {
                    return None;
                }
                word.get_or_insert_default().extend(&chars[i + 1..end]);
                i = end;
            }
            ' ' | '\t' => words.extend(word.take()),
            '\n' | ';' | '|' | '&' => {
                words.extend(word.take());
                let both = (c == '&' || c == '|') && next == Some(c);
                if c == '&' && !both {
                    return None;
                }
                i += usize::from(both);
                if words.is_empty() {
                    // Blank lines between commands, never an operator with nothing before it.
                    if c != '\n' {
                        return None;
                    }
                } else {
                    commands.push(std::mem::take(&mut words));
                    open = both || c == '|';
                }
            }
            '>' => {
                // Only `2>&1`, `>&2` and `>/dev/null`, with an optional 1 or 2 before.
                if let Some(before) = word.take() {
                    if before != "1" && before != "2" {
                        return None;
                    }
                }
                let rest: String = chars[i + 1..].iter().collect();
                let ends = |tail: &str| tail.chars().next().is_none_or(|d| " \t\n;|&".contains(d));
                let used = ["&1", "&2", "/dev/null", " /dev/null"]
                    .iter()
                    .find(|p| rest.strip_prefix(**p).is_some_and(ends))?;
                i += used.len();
            }
            '<' => return None,
            // Unquoted, these are globs, comments and zsh's expansions.
            '*' | '?' | '[' | ']' | '#' | '^' => return None,
            '~' if word.is_none() => return None,
            '=' if word.is_none() => return None,
            other => word.get_or_insert_default().push(other),
        }
        i += 1;
    }
    words.extend(word);
    if !words.is_empty() {
        commands.push(words);
    } else if open {
        return None;
    }
    (!commands.is_empty()).then_some(commands)
}

/// The folder a command runs in, and whether it is one whose files may be read.
struct Place {
    folder: Option<PathBuf>,
    /// A working folder, not the home directory, an ancestor of it, or the system's.
    project: bool,
}

impl Place {
    fn new(ctx: &Context) -> Place {
        let folder = ctx.cwd.as_deref().map(PathBuf::from).filter(|p| {
            p.is_absolute() && !p.components().any(|c| hidden(&c.as_os_str().to_string_lossy()))
        });
        let project = folder.as_deref().is_some_and(|f| {
            let system = ["/etc", "/proc", "/sys", "/dev", "/root", "/var/log", "/private/etc"];
            let above_home = ctx.home.as_deref().is_none_or(|h| Path::new(h).starts_with(f));
            !above_home && f.parent().is_some() && !system.iter().any(|s| f.starts_with(s))
        });
        Place { folder, project }
    }

    /// Whether `path` names something in the folder that is neither hidden nor
    /// a credential, links followed.
    fn holds(&self, path: &str) -> bool {
        let Some(folder) = &self.folder else {
            return false;
        };
        let plain = !path.is_empty()
            && !path.starts_with('-')
            && !path.starts_with('/')
            && !path.contains(':')
            && !path.split('/').any(|part| part != "." && hidden(part))
            && !secretive(path);
        if !plain {
            return false;
        }
        match std::fs::canonicalize(folder.join(path)) {
            Ok(real) => std::fs::canonicalize(folder).is_ok_and(|home| {
                real.strip_prefix(&home).is_ok_and(|inner| {
                    let inner = inner.to_string_lossy();
                    !inner.split('/').any(hidden) && !secretive(&inner)
                })
            }),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        }
    }

    /// Every one of `paths` may be read.
    fn reads(&self, paths: &[&str]) -> bool {
        paths.is_empty() || (self.project && paths.iter().all(|p| *p == "-" || self.holds(p)))
    }
}

fn hidden(part: &str) -> bool {
    part.starts_with('.')
}

/// A name that holds, or leads to, a credential.
fn secretive(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "id_rsa", "id_ed25519", "id_ecdsa", "kubeconfig", "credential", "secret", "token", "passwd",
        "password", "shadow", "private", "apikey", "api_key", "_key", "keychain", "keyring",
        "environ", ".pem", ".p12", ".pfx", ".key", ".tfstate", ".tfvars", ".kdbx", "netrc",
    ]
    .iter()
    .any(|p| t.contains(p))
}

/// The arguments of a command split by a program's list of flags: `short` may
/// cluster (`-la`), `long` must be spelled whole, `valued` take the next word or
/// `=value`. `None` for any other word that starts with `-`.
fn operands<'a>(
    args: &'a [String],
    short: &str,
    long: &[&str],
    valued: &[&str],
) -> Option<Vec<&'a str>> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let arg = arg.as_str();
        i += 1;
        if arg == "--" {
            out.extend(args[i..].iter().map(String::as_str));
            break;
        }
        if arg == "-" || !arg.starts_with('-') {
            out.push(arg);
        } else if valued.contains(&arg) {
            // The value is a word of its own and is not an option.
            if args.get(i).is_none_or(|v| v.starts_with('-')) {
                return None;
            }
            i += 1;
        } else if long.contains(&arg)
            || arg.split_once('=').is_some_and(|(name, _)| name.starts_with("--") && valued.contains(&name))
        {
        } else {
            let cluster = &arg[1..];
            if cluster.starts_with('-') || !cluster.chars().all(|c| short.contains(c)) {
                return None;
            }
        }
    }
    Some(out)
}

/// `-20`, as `head` and `log` take a count.
fn count(arg: &str) -> bool {
    arg.strip_prefix('-').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn one(words: &[String], place: &Place) -> Grade {
    let Some((name, args)) = words.split_first() else {
        return Grade::Final;
    };
    let name = name.as_str();
    if place.folder.is_none() && !args.is_empty() && name != "echo" {
        return Grade::Final;
    }
    let read = |ok: bool| if ok { Grade::Read } else { Grade::Final };
    // Reads the files it names, and standard input when it names none.
    let files = |short: &str, long: &[&str], valued: &[&str]| {
        read(operands(args, short, long, valued).is_some_and(|o| place.reads(&o)))
    };
    let bare = |short: &str| read(operands(args, short, &[], &[]).is_some_and(|o| o.is_empty()));
    match name {
        "echo" => Grade::Read,
        "true" | "false" => read(args.is_empty()),
        "pwd" => bare("LP"),
        "whoami" | "uptime" => bare(""),
        "id" => bare("ugGn"),
        "uname" => bare("asrmnpo"),
        "df" | "free" => bare("hkmg"),
        "which" => read(operands(args, "a", &[], &[]).is_some_and(|o| o.iter().all(|w| !w.contains('/')))),
        "date" => read(operands(args, "uRI", &[], &[]).is_some_and(|o| o.iter().all(|w| w.starts_with('+')))),
        // Names only, so any folder will do, but not one outside this one.
        "ls" => read(
            operands(args, "laAhHtrSRF1dis", &["--color=auto", "--color=never"], &[])
                .is_some_and(|o| o.iter().all(|p| *p == "." || place.holds(p))),
        ),
        "cat" => files("n", &[], &[]),
        "head" | "tail" => {
            let rest: Vec<String> = args.iter().filter(|a| !count(a)).cloned().collect();
            read(operands(&rest, "q", &[], &["-n", "-c"]).is_some_and(|o| place.reads(&o)))
        }
        "wc" => files("lwcmL", &[], &[]),
        "stat" | "file" => files("Lbh", &[], &[]),
        "du" => files("shkmc", &[], &["-d", "--max-depth"]),
        "diff" => files("urNqwbB", &["--brief"], &["-U"]).max(match args.iter().any(|a| a.starts_with('-') && a.contains('r')) {
            // A recursive comparison opens hidden files.
            true => Grade::Final,
            false => Grade::Read,
        }),
        "cut" => files("s", &[], &["-d", "-f", "-c", "-b"]),
        "sort" => files("rnuhfbVt", &[], &["-k"]),
        "uniq" => read(
            // A second operand is the file it writes.
            operands(args, "cdui", &[], &[]).is_some_and(|o| o.len() <= 1 && place.reads(&o)),
        ),
        "md5sum" | "sha1sum" | "sha256sum" | "shasum" => files("b", &[], &[]),
        "grep" | "egrep" | "fgrep" => grep(args, place),
        "rg" => {
            let flags = operands(
                args,
                "nilcwFSsvx",
                &["--files", "--line-number", "--ignore-case", "--fixed-strings", "--count", "--json"],
                &["-A", "-B", "-C", "-m", "-t", "-T", "-e", "--type"],
            );
            read(flags.is_some_and(|o| {
                let listing = args.iter().any(|a| a == "--files" || a == "-e");
                let paths = o.get(usize::from(!listing)..).unwrap_or_default();
                place.project && paths.iter().all(|p| *p == "." || place.holds(p))
            }))
        }
        "find" => read(place.project && find(args, place)),
        "sed" => read(matches!(args, [n, script, paths @ ..]
            if n == "-n"
                && script.strip_suffix('p').is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit() || b == b','))
                && paths.iter().all(|p| !p.starts_with('-'))
                && place.reads(&paths.iter().map(String::as_str).collect::<Vec<_>>()))),
        "systemctl" => read(matches!(args, [verb, unit]
            if matches!(verb.as_str(), "status" | "is-active" | "is-enabled")
                && !unit.starts_with('-'))),
        "git" => git(args, place),
        "mkdir" | "touch" => {
            let flags = if name == "mkdir" { "p" } else { "" };
            match operands(args, flags, &[], &[]) {
                Some(o) if place.project && !o.is_empty() && o.iter().all(|p| place.holds(p)) => Grade::Undo,
                _ => Grade::Final,
            }
        }
        _ if place.project && build(name, args, place) => Grade::Once,
        _ => Grade::Final,
    }
}

fn grep(args: &[String], place: &Place) -> Grade {
    // Recursion would open hidden files unless both are left out by name.
    let exclude = ["--exclude=.*", "--exclude-dir=.*"];
    let recursive = args.iter().any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('r'));
    let rest: Vec<String> = args.iter().filter(|a| !exclude.contains(&a.as_str())).cloned().collect();
    let Some(found) = operands(
        &rest,
        "rnilLcwxvFEPohHsqIa",
        &["--line-number", "--ignore-case", "--color=never", "--color=auto"],
        &["-A", "-B", "-C", "-m", "-e"],
    ) else {
        return Grade::Final;
    };
    let named = rest.iter().any(|a| a == "-e");
    let paths = found.get(usize::from(!named)..).unwrap_or_default();
    let ok = if recursive {
        exclude.iter().all(|e| args.iter().any(|a| a == e))
            && place.project
            && paths.iter().all(|p| *p == "." || place.holds(p))
    } else {
        place.reads(paths)
    };
    if ok {
        Grade::Read
    } else {
        Grade::Final
    }
}

/// Listing names: starting points, then a few tests with one value each.
fn find(args: &[String], place: &Place) -> bool {
    let start = args.iter().take_while(|a| !a.starts_with('-')).count();
    let (paths, tests) = args.split_at(start);
    paths.iter().all(|p| p == "." || place.holds(p))
        && tests.len() % 2 == 0
        && tests.chunks(2).all(|t| {
            matches!(
                t[0].as_str(),
                "-name" | "-iname" | "-type" | "-maxdepth" | "-mindepth" | "-path" | "-newer"
            ) && !t[1].starts_with('-')
                && (t[0] != "-newer" || place.holds(&t[1]))
        })
}

/// A build or test command with nothing on it that reaches outside the folder.
fn build(name: &str, args: &[String], place: &Place) -> bool {
    let Some((sub, rest)) = args.split_first() else {
        return matches!(name, "make" | "pytest");
    };
    let within = |o: Vec<&str>| {
        o.iter().all(|w| {
            let w = w.strip_suffix("/...").unwrap_or(w);
            w == "." || place.holds(w)
        })
    };
    let script = |s: &str| matches!(s, "test" | "build" | "lint" | "check" | "typecheck");
    match name {
        "cargo" => {
            matches!(sub.as_str(), "build" | "check" | "test" | "clippy" | "doc" | "bench")
                && operands(
                    rest,
                    "qv",
                    &["--release", "--all", "--workspace", "--all-targets", "--all-features", "--lib", "--bins", "--tests", "--locked", "--offline", "--no-fail-fast"],
                    &["-p", "--package", "--features", "--bin", "--test"],
                )
                .is_some_and(within)
        }
        "go" => {
            matches!(sub.as_str(), "build" | "test" | "vet")
                && operands(rest, "v", &["-race", "-short", "-count=1"], &["-run"]).is_some_and(within)
        }
        "npm" | "pnpm" | "yarn" | "bun" => match rest {
            [] => script(sub),
            [name] => sub == "run" && script(name),
            _ => false,
        },
        "make" => args.iter().all(|a| script(a) || a == "fmt"),
        "pytest" => operands(args, "qvx", &[], &["-k"]).is_some_and(within),
        _ => false,
    }
}

fn git(args: &[String], place: &Place) -> Grade {
    let args = match args {
        [c, set, rest @ ..] if c == "-c" && set == "core.fsmonitor=false" => rest,
        _ => args,
    };
    let Some((sub, rest)) = args.split_first() else {
        return Grade::Final;
    };
    let Some(folder) = place.folder.as_deref().filter(|_| place.project) else {
        return Grade::Final;
    };
    if !crate::repo::quiet(folder) {
        return Grade::Final;
    }
    let paths = |o: Vec<&str>| o.iter().all(|p| *p == "." || place.holds(p));
    let names = |o: &[&str]| o.iter().all(|p| !p.contains(':') && !hidden(p) && !secretive(p));
    let read = |ok: bool| if ok { Grade::Read } else { Grade::Final };
    let undo = |ok: bool| if ok { Grade::Undo } else { Grade::Final };
    let flags: &[&str] = &["--no-ext-diff", "--no-textconv"];
    let sealed = flags.iter().all(|f| rest.iter().take_while(|a| *a != "--").any(|a| a == f));
    match sub.as_str() {
        "status" => read(
            operands(rest, "sb", &["--short", "--branch", "--porcelain"], &[]).is_some_and(paths),
        ),
        "log" => {
            let rest: Vec<String> = rest.iter().filter(|a| !count(a)).cloned().collect();
            read(
                operands(
                    &rest,
                    "",
                    &["--oneline", "--graph", "--stat", "--all", "--no-ext-diff", "--no-textconv"],
                    &["-n"],
                )
                .is_some_and(|o| names(&o) && (sealed || !rest.iter().any(|a| a == "--stat"))),
            )
        }
        "diff" | "show" => read(
            sealed
                && operands(
                    rest,
                    "",
                    &["--no-ext-diff", "--no-textconv", "--stat", "--cached", "--staged", "--name-only", "--name-status"],
                    &[],
                )
                .is_some_and(|o| names(&o)),
        ),
        "rev-parse" => read(
            operands(rest, "", &["--short", "--abbrev-ref", "--show-toplevel"], &[]).is_some_and(|o| names(&o)),
        ),
        "branch" => match operands(rest, "arv", &["--all", "--list", "--show-current", "--remotes"], &[]) {
            Some(o) if o.is_empty() => Grade::Read,
            Some(o) => undo(rest.len() == 1 && names(&o)),
            None => Grade::Final,
        },
        "add" => undo(operands(rest, "A", &["--all"], &[]).is_some_and(paths)),
        "commit" => undo(matches!(rest, [m, _] if m == "-m")),
        "switch" => undo(matches!(rest, [c, name] if c == "-c" && !name.starts_with('-'))),
        "checkout" => undo(matches!(rest, [b, name] if b == "-b" && !name.starts_with('-'))),
        _ => Grade::Final,
    }
}
