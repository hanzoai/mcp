//! What a shell command risks. The command is read as a shell reads it: every
//! part of a chain, every substitution and every wrapped command, and the
//! answer is the riskiest of them. It is an allow list: a program, flag or
//! construct that is not known to be harmless is `Final`. `hanzo-shell` reads
//! the same command a second time and can only make the answer stricter.

use super::git::git;
use crate::Risk;

/// The deepest a command nests in another before it is not read.
const DEPTH: u8 = 6;
/// The longest command read.
const LONGEST: usize = 16 * 1024;

/// How far `command` reaches.
pub fn risk(command: &str, home: Option<&str>) -> Risk {
    if command.len() > LONGEST || command.chars().any(hidden) {
        return Risk::Final;
    }
    let own = read(command, 0);
    if own == Risk::Final {
        return own;
    }
    let context = hanzo_shell::Context::new(None, home);
    match hanzo_shell::classify(command, &context).risk {
        hanzo_shell::Risk::Allow => own,
        _ => Risk::Final,
    }
}

/// Characters that show as nothing or reorder what is shown.
pub(super) fn hidden(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c, '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

fn worst(a: Risk, b: Risk) -> Risk {
    let rank = |r: Risk| match r {
        Risk::Read => 0,
        Risk::Undo => 1,
        Risk::Final => 2,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

#[derive(Default)]
struct Word {
    text: String,
    /// Holds a substitution or a variable, so what it says is not on screen.
    unknown: bool,
}

#[derive(Default)]
struct Script {
    commands: Vec<Vec<Word>>,
    /// Substituted commands, read on their own.
    nested: Vec<String>,
}

/// Splits a script into simple commands. `None` for anything not understood.
fn split(source: &str) -> Option<Script> {
    let chars: Vec<char> = source.chars().collect();
    let mut script = Script::default();
    let mut command: Vec<Word> = Vec::new();
    let mut word = Word::default();
    let mut open = false;
    let mut i = 0;

    macro_rules! end_word {
        () => {
            if open {
                command.push(std::mem::take(&mut word));
                open = false;
            }
        };
    }
    macro_rules! end_command {
        () => {
            end_word!();
            if !command.is_empty() {
                script.commands.push(std::mem::take(&mut command));
            }
        };
    }

    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\'' => {
                let end = (i + 1..chars.len()).find(|&j| chars[j] == '\'')?;
                word.text.extend(&chars[i + 1..end]);
                open = true;
                i = end;
            }
            '"' => {
                open = true;
                i += 1;
                loop {
                    match *chars.get(i)? {
                        '"' => break,
                        '\\' => {
                            word.text.push(*chars.get(i + 1)?);
                            i += 1;
                        }
                        '$' => i = dollar(&chars, i, &mut word, &mut script)?,
                        '`' => i = tick(&chars, i, &mut word, &mut script)?,
                        other => word.text.push(other),
                    }
                    i += 1;
                }
            }
            '\\' => {
                let n = next?;
                if n != '\n' {
                    word.text.push(n);
                    open = true;
                }
                i += 1;
            }
            '$' => {
                open = true;
                i = dollar(&chars, i, &mut word, &mut script)?;
            }
            '`' => {
                open = true;
                i = tick(&chars, i, &mut word, &mut script)?;
            }
            '#' if !open => {
                while i + 1 < chars.len() && chars[i + 1] != '\n' {
                    i += 1;
                }
            }
            ' ' | '\t' => {
                end_word!();
            }
            '\n' | ';' => {
                end_command!();
            }
            '|' => {
                end_command!();
                if matches!(next, Some('|') | Some('&')) {
                    i += 1;
                }
            }
            '&' if next == Some('&') => {
                end_command!();
                i += 1;
            }
            '&' if next == Some('>') => return None,
            '&' => {
                end_command!();
            }
            '>' | '<' => {
                // A leading file descriptor belongs to the redirection.
                if open && word.text.chars().all(|d| d.is_ascii_digit()) {
                    word = Word::default();
                    open = false;
                }
                end_word!();
                if c == '<' && matches!(next, Some('<') | Some('(') | Some('>')) {
                    return None;
                }
                if c == '>' && next == Some('(') {
                    return None;
                }
                let mut j = i + 1;
                if c == '>' && next == Some('&') && matches!(chars.get(i + 2), Some('1' | '2')) {
                    i += 2;
                } else {
                    while chars.get(j) == Some(&' ') {
                        j += 1;
                    }
                    let start = j;
                    while chars.get(j).is_some_and(|d| !" \t\n;|&<>".contains(*d)) {
                        j += 1;
                    }
                    let target: String = chars[start..j].iter().collect();
                    if target != "/dev/null" {
                        return None;
                    }
                    i = j - 1;
                }
            }
            '(' | ')' | '{' | '}' => {
                // `{}` is the placeholder of find and xargs, nothing else is read.
                if c == '{' && next == Some('}') {
                    word.text.push_str("{}");
                    open = true;
                    i += 1;
                } else {
                    return None;
                }
            }
            other => {
                word.text.push(other);
                open = true;
            }
        }
        i += 1;
    }
    if open {
        command.push(word);
    }
    if !command.is_empty() {
        script.commands.push(command);
    }
    Some(script)
}

/// Reads `$name`, `${name}` or `$(command)` at `i`; returns the last index used.
fn dollar(chars: &[char], i: usize, word: &mut Word, script: &mut Script) -> Option<usize> {
    word.unknown = true;
    match chars.get(i + 1) {
        Some('(') => {
            if chars.get(i + 2) == Some(&'(') {
                return None;
            }
            let mut depth = 0usize;
            let mut quote = None;
            for j in i + 1..chars.len() {
                let c = chars[j];
                match quote {
                    Some(q) if c == q => quote = None,
                    Some(_) => {}
                    None if c == '\'' || c == '"' => quote = Some(c),
                    None if c == '(' => depth += 1,
                    None if c == ')' => {
                        depth -= 1;
                        if depth == 0 {
                            script.nested.push(chars[i + 2..j].iter().collect());
                            return Some(j);
                        }
                    }
                    None => {}
                }
            }
            None
        }
        Some(c) if c.is_ascii_alphabetic() || *c == '_' || *c == '{' => {
            let braced = *c == '{';
            let mut j = i + if braced { 2 } else { 1 };
            let start = j;
            while chars
                .get(j)
                .is_some_and(|d| d.is_ascii_alphanumeric() || *d == '_')
            {
                j += 1;
            }
            let name: String = chars[start..j].iter().collect();
            if secretive(&name) || (braced && chars.get(j) != Some(&'}')) {
                return None;
            }
            word.text.push('$');
            word.text.push_str(&name);
            Some(if braced { j } else { j - 1 })
        }
        _ => None,
    }
}

fn tick(chars: &[char], i: usize, word: &mut Word, script: &mut Script) -> Option<usize> {
    word.unknown = true;
    let end = (i + 1..chars.len()).find(|&j| chars[j] == '`')?;
    script.nested.push(chars[i + 1..end].iter().collect());
    Some(end)
}

/// A name or path that holds, or leads to, a credential.
fn secretive(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    const PARTS: &[&str] = &[
        ".ssh",
        ".env",
        ".aws",
        ".kube",
        "kubeconfig",
        ".netrc",
        "id_rsa",
        "id_ed25519",
        "credential",
        "secret",
        "token",
        "passwd",
        "password",
        "shadow",
        ".gnupg",
        ".npmrc",
        ".pypirc",
        ".pem",
        ".p12",
        "private",
        "apikey",
        "api_key",
        "_key",
        "keychain",
        "environ",
        "_history",
        ".docker/config",
        ".hanzo",
        ".claude",
        ".codex",
        "keyring",
    ];
    PARTS.iter().any(|p| t.contains(p))
}

fn read(source: &str, depth: u8) -> Risk {
    if depth > DEPTH {
        return Risk::Final;
    }
    let Some(script) = split(source) else {
        return Risk::Final;
    };
    if script.commands.is_empty() {
        return Risk::Final;
    }
    let mut risk = Risk::Read;
    for inner in &script.nested {
        risk = worst(risk, read(inner, depth + 1));
    }
    for command in &script.commands {
        risk = worst(risk, simple(command, depth));
    }
    risk
}

/// Variables that may be set in front of a command without changing what runs.
const SETTINGS: &[&str] = &[
    "CI",
    "NODE_ENV",
    "RUST_LOG",
    "RUST_BACKTRACE",
    "NO_COLOR",
    "FORCE_COLOR",
    "CARGO_TERM_COLOR",
];

fn simple(words: &[Word], depth: u8) -> Risk {
    let mut words = words;
    while let Some(first) = words.first() {
        match first.text.split_once('=') {
            Some((name, _)) if SETTINGS.contains(&name) && !first.unknown => words = &words[1..],
            Some(_) => return Risk::Final,
            None => break,
        }
    }
    let Some((head, rest)) = words.split_first() else {
        return Risk::Final;
    };
    if head.unknown || !head.text.is_ascii() {
        return Risk::Final;
    }
    let name = ["/bin/", "/usr/bin/", "/usr/local/bin/"]
        .iter()
        .find_map(|d| head.text.strip_prefix(d))
        .unwrap_or(&head.text);
    // Words that only print take anything; every other program must be given
    // arguments that can be read on screen.
    if matches!(name, "echo" | "printf") {
        return Risk::Read;
    }
    if rest.iter().any(|w| {
        w.unknown
            || secretive(&w.text)
            || (w.text.starts_with('-') && !w.text.is_ascii())
            || hidden_glob(&w.text)
    }) {
        return Risk::Final;
    }
    let args: Vec<&str> = rest.iter().map(|w| w.text.as_str()).collect();
    let any = |flags: &[&str]| {
        args.iter().any(|a| {
            flags
                .iter()
                .any(|f| a == f || (f.starts_with("--") && a.starts_with(&format!("{f}="))))
        })
    };
    // A short flag, alone or in a cluster such as `-rno`.
    let short = |letter: char| {
        args.iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(letter))
    };
    let operands = args.iter().filter(|a| !a.starts_with('-')).count();
    let read_if = |ok: bool| if ok { Risk::Read } else { Risk::Final };
    let undo_if = |ok: bool| if ok { Risk::Undo } else { Risk::Final };
    match name {
        "ls" | "cat" | "head" | "tail" | "wc" | "grep" | "egrep" | "fgrep" | "pwd" | "which"
        | "type" | "whoami" | "id" | "uname" | "df" | "du" | "free" | "uptime" | "stat"
        | "file" | "diff" | "cmp" | "cut" | "tr" | "basename" | "dirname" | "realpath"
        | "readlink" | "sleep" | "true" | "false" | "test" | "seq" | "md5sum" | "sha256sum"
        | "cd" => Risk::Read,
        "rg" => read_if(!any(&["--pre", "--hostname-bin"])),
        "tree" => read_if(!short('o')),
        "sort" => read_if(!short('o') && !any(&["--output", "--compress-program"])),
        "uniq" => read_if(operands <= 1),
        "date" => read_if(
            !short('s')
                && !any(&["--set"])
                && args
                    .iter()
                    .all(|a| a.starts_with('-') || a.starts_with('+')),
        ),
        "hostname" => read_if(args.is_empty()),
        "ps" => read_if(args.iter().all(|a| a.starts_with('-') || !a.contains('e'))),
        "jq" => read_if(!args.iter().any(|a| a.contains("env") || a.contains("ENV"))),
        "sed" => read_if(
            matches!(args.as_slice(), ["-n", script, ..] if print_only(script))
                && !args[2..].iter().any(|a| a.starts_with('-')),
        ),
        "find" => read_if(!any(&[
            "-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf",
            "-fls",
        ])),
        "journalctl" => {
            read_if(!args.iter().any(|a| {
                a.starts_with("--vacuum") || matches!(*a, "--rotate" | "--flush" | "--sync")
            }))
        }
        "systemctl" => {
            read_if(args.iter().find(|a| !a.starts_with('-')).is_some_and(|a| {
                matches!(*a, "status" | "is-active" | "list-units" | "is-enabled")
            }))
        }
        "kubectl" => read_if(
            matches!(
                args.first(),
                Some(&("get" | "describe" | "logs" | "version" | "explain"))
            ) && !args.iter().any(|a| {
                a.contains("secret") || a.starts_with("--raw") || a.starts_with("--kubeconfig")
            }),
        ),
        "docker" => read_if(matches!(args.first(), Some(&("ps" | "images" | "logs")))),
        "gh" => read_if(
            matches!(
                (args.first().copied(), args.get(1).copied()),
                (
                    Some("pr"),
                    Some("view" | "list" | "diff" | "checks" | "status")
                ) | (Some("issue" | "run"), Some("view" | "list"))
            ) && !any(&["--web", "-w"]),
        ),
        "git" => git(&args),
        "cargo" => match args.first().copied() {
            Some("metadata" | "tree" | "--version" | "-V") => read_if(!any(&["--config"])),
            Some("build" | "check" | "test" | "clippy" | "fmt" | "doc" | "bench" | "nextest") => {
                undo_if(!any(&[
                    "--config",
                    "--allow-dirty",
                    "--allow-no-vcs",
                    "-Z",
                    "--target-dir",
                    "--out-dir",
                ]))
            }
            _ => Risk::Final,
        },
        "go" => match args.first().copied() {
            Some("version" | "list") => Risk::Read,
            Some("env") => read_if(!short('w') && !short('u')),
            Some("build" | "test" | "vet" | "fmt") => undo_if(!args.iter().any(|a| {
                a.starts_with("-exec") || a.starts_with("-toolexec") || a.starts_with("-o")
            })),
            _ => Risk::Final,
        },
        "npm" | "pnpm" | "yarn" | "bun" => {
            const SCRIPTS: &[&str] = &["test", "build", "lint", "check", "typecheck", "format"];
            match args.first().copied() {
                Some("ls" | "list" | "why") => Risk::Read,
                Some("run") => undo_if(args.get(1).is_some_and(|s| SCRIPTS.contains(s))),
                Some(script) => undo_if(SCRIPTS.contains(&script)),
                None => Risk::Final,
            }
        }
        "make" => undo_if(
            args.iter()
                .all(|a| matches!(*a, "test" | "build" | "check" | "lint" | "fmt")),
        ),
        "pytest" | "jest" | "vitest" | "tsc" | "eslint" | "ruff" | "prettier" | "rustfmt" => {
            undo_if(
                !args.iter().any(|a| {
                    a.starts_with("--config") || a.starts_with("-c") || a.starts_with("-p")
                }),
            )
        }
        "mkdir" | "touch" => undo_if(
            args.iter()
                .all(|a| !a.starts_with('/') && !a.starts_with('~') && !a.contains("..")),
        ),
        "bash" | "sh" | "zsh" => match rest {
            [flag, script] if matches!(flag.text.as_str(), "-c" | "-lc" | "-ic") => {
                read(&script.text, depth + 1)
            }
            _ => Risk::Final,
        },
        "env" | "nice" | "nohup" | "time" | "timeout" | "command" | "xargs" | "stdbuf" => {
            wrapped(name, rest, depth)
        }
        _ => Risk::Final,
    }
}

/// A glob that reaches names starting with a dot.
fn hidden_glob(text: &str) -> bool {
    text.contains(['*', '?', '['])
        && text
            .split('/')
            .any(|part| part.starts_with('.') && part.contains(['*', '?', '[']))
}

fn print_only(script: &str) -> bool {
    script
        .strip_suffix('p')
        .is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit() || c == ','))
}

/// The command another command runs.
fn wrapped(name: &str, rest: &[Word], depth: u8) -> Risk {
    let mut i = 0;
    if name == "timeout" {
        while rest.get(i).is_some_and(|w| w.text.starts_with('-')) {
            i += 1;
        }
        i += 1; // the duration
    } else if name == "env" {
        while rest.get(i).is_some_and(|w| {
            w.text
                .split_once('=')
                .is_some_and(|(n, _)| SETTINGS.contains(&n))
        }) {
            i += 1;
        }
    }
    let Some(inner) = rest.get(i..).filter(|r| {
        r.first()
            .is_some_and(|w| !w.text.starts_with('-') && !w.text.contains('='))
    }) else {
        return Risk::Final;
    };
    let risk = simple(inner, depth + 1);
    // xargs adds arguments nobody has seen.
    if name == "xargs"
        && !matches!(
            inner.first().map(|w| w.text.as_str()),
            Some("ls" | "wc" | "grep" | "echo" | "stat" | "file")
        )
    {
        return Risk::Final;
    }
    risk
}
