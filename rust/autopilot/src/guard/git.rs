//! What a git command risks.

use crate::Risk;

pub(super) fn git(args: &[&str]) -> Risk {
    let mut args = args;
    while let ["--no-pager", rest @ ..] | ["-C", _, rest @ ..] = args {
        args = rest;
    }
    let Some((sub, rest)) = args.split_first() else {
        return Risk::Final;
    };
    if rest.iter().any(|a| {
        a.starts_with("--output")
            || *a == "--ext-diff"
            || *a == "--textconv"
            || a.starts_with("--open-files")
            || a.starts_with("--upload-pack")
            || a.starts_with("--receive-pack")
            || a.starts_with("--exec")
    }) {
        return Risk::Final;
    }
    let flags_only = |allowed: &[&str]| rest.iter().all(|a| allowed.contains(a));
    let undo_if = |ok: bool| if ok { Risk::Undo } else { Risk::Final };
    match *sub {
        "status" | "log" | "show" | "diff" | "blame" | "rev-parse" | "ls-files" | "describe"
        | "shortlog" => Risk::Read,
        "branch"
            if flags_only(&[
                "-a",
                "-r",
                "-v",
                "-vv",
                "--all",
                "--list",
                "--show-current",
                "--remotes",
            ]) =>
        {
            Risk::Read
        }
        "branch" => undo_if(matches!(rest, [name] if !name.starts_with('-'))),
        "remote" if flags_only(&["-v"]) => Risk::Read,
        "stash" => match rest.first().copied() {
            Some("list" | "show") => Risk::Read,
            None | Some("push" | "pop" | "apply") => Risk::Undo,
            _ => Risk::Final,
        },
        "add" => Risk::Undo,
        "commit" => undo_if(!rest.iter().any(|a| *a == "-n" || *a == "--no-verify")),
        "fetch" => undo_if(!rest.iter().any(|a| {
            matches!(*a, "-f" | "--force" | "--prune" | "-p")
                || a.contains(':')
                || a.starts_with('+')
        })),
        "checkout" => undo_if(matches!(rest, ["-b", name] if !name.starts_with('-'))),
        "switch" => undo_if(
            matches!(rest, [name] if !name.starts_with('-'))
                || matches!(rest, ["-c", name] if !name.starts_with('-')),
        ),
        _ => Risk::Final,
    }
}
