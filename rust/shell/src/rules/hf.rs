//! Hugging Face CLI. The legacy `repo` / `repo-files` and current `repos`
//! namespaces coexist across installations. Never discard an unresolved word.
use crate::val::Val;
use crate::verdict::Kind;
use crate::walk::Walker;

impl Walker<'_> {
    pub(super) fn hf(&mut self, args: &[Val]) {
        if args
            .iter()
            .filter_map(Val::exact)
            .any(|v| matches!(v, "--token" | "--show-token") || v.starts_with("--token="))
        {
            self.deny(Kind::Credential, "hf exposes a token on the command line");
            return;
        }
        let Some(words) = args.iter().map(Val::exact).collect::<Option<Vec<_>>>() else {
            self.ask(Kind::Unknown, "hf arguments are not fully resolved");
            return;
        };

        match words.as_slice() {
            ["--version"] | ["version"] | ["auth", "whoami"] => {}
            [path @ .., "--help" | "-h"] if help_path(path) => {}
            ["models", "info", id] | ["repo" | "repos", "tag", "list", id] if repo_id(id) => {}
            ["models", "ls" | "list", options @ ..] if list_options(options) => {}
            ["repos", "ls" | "list"] => {}
            ["auth", "token", ..] => self.deny(Kind::Credential, "hf exposes a login token"),
            ["auth" | "env", ..] => {
                self.ask(Kind::Credential, "hf reads or changes login settings")
            }
            ["repo-files", "delete", ..] | ["repos", "delete-files", ..] => {
                self.ask(Kind::Destructive, "hf deletes files from a Hub repository");
            }
            ["upload", options @ ..]
                if options
                    .iter()
                    .any(|v| *v == "--delete" || v.starts_with("--delete=")) =>
            {
                self.ask(
                    Kind::Destructive,
                    "hf upload publishes and deletes Hub files",
                );
            }
            ["repo" | "repos", "delete", ..]
            | ["repo" | "repos", "tag" | "branch", "delete", ..] => {
                self.deny(Kind::Destructive, "hf removes Hub content or references");
            }
            ["upload" | "upload-large-folder", ..]
            | ["repo" | "repos", "create" | "move" | "settings" | "duplicate" | "cp", ..]
            | ["repo" | "repos", "tag" | "branch", "create", ..] => {
                self.ask(
                    Kind::Publishing,
                    "hf publishes files or changes a Hub repository",
                );
            }
            ["download", ..] => self.ask(Kind::Write, "hf downloads files to disk"),
            ["jobs", ..] => self.ask(Kind::Code, "hf manages remote compute jobs"),
            _ => self.ask(Kind::Unknown, "unrecognized hf command or options"),
        }
    }
}

// Never treat a trailing --help passed to a job or extension as CLI help.
fn help_path(path: &[&str]) -> bool {
    matches!(
        path,
        [] | ["auth"
            | "repo"
            | "repos"
            | "repo-files"
            | "models"
            | "datasets"
            | "spaces"
            | "download"
            | "upload"
            | "upload-large-folder"
            | "cache"
            | "jobs"
            | "version"]
            | ["auth", "whoami" | "login" | "logout" | "list" | "switch"]
            | ["repo-files", "delete"]
            | ["repos", "delete-files" | "ls" | "list"]
            | [
                "repo" | "repos",
                "tag" | "branch" | "delete" | "move" | "settings" | "create"
            ]
            | ["repo" | "repos", "tag", "list"]
            | ["models", "info" | "ls" | "list"]
    )
}

fn name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
        && !s.contains("..")
        && !s.contains("--")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn repo_id(s: &str) -> bool {
    s.split_once('/')
        .map_or_else(|| name(s), |(org, repo)| name(org) && name(repo))
}

fn list_options(mut args: &[&str]) -> bool {
    loop {
        args = match args {
            [] => return true,
            ["--json", rest @ ..] => rest,
            ["--author" | "--search", value, rest @ ..] if name(value) => rest,
            ["--limit", value, rest @ ..]
                if value.bytes().all(|b| b.is_ascii_digit())
                    && value.parse::<u32>().is_ok_and(|n| n > 0) =>
            {
                rest
            }
            _ => return false,
        }
    }
}
